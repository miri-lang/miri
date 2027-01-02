// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! GPU context: instance, adapter, device, queue.
//!
//! A single process-wide `GpuContext` is held in a `OnceCell`. All
//! buffer / kernel FFI functions look it up via `get_gpu_context`.

use crate::fault::{register_shutdown_look, FaultWord};
use once_cell::sync::Lazy;
use parking_lot::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use wgpu::{Adapter, Device, Features, Instance, Queue};

/// The process-wide GPU context. `None` until the first lazy initialization
/// and again after `miri_gpu_reset_context()` drops a lost device so the next
/// launch rebuilds a fresh one on the currently active adapter.
pub static GPU_CONTEXT: Lazy<RwLock<Option<Arc<GpuContext>>>> = Lazy::new(|| RwLock::new(None));

/// Monotonic device-generation counter. Every resident device buffer is tagged
/// with the generation current when it was allocated; a buffer whose tag no
/// longer matches [`current_device_generation`] belongs to a device that has
/// since been reset and must not be bound on the replacement device.
static DEVICE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Cached answer to "can this machine reach a GPU adapter?". `None` until the
/// first probe; cleared by `miri_gpu_reset_context` so a reset that follows an
/// adapter change re-probes rather than repeating a stale answer. Adapter
/// enumeration costs milliseconds, and a program is free to ask the question in
/// a loop, so the answer is not re-derived on every call.
static ADAPTER_AVAILABLE: RwLock<Option<bool>> = RwLock::new(None);

#[derive(Debug, Clone)]
pub enum GpuError {
    NoAdapter,
    DeviceCreationFailed(String),
    NotInitialized,
    BufferCreationFailed,
    ShaderCompilationFailed(String),
    KernelNotFound(String),
    InvalidDimensions,
    /// A kernel referenced a scalar type (e.g. WGSL `i64`/`u64`/`f64`) that
    /// the active adapter does not advertise via the matching wgpu feature
    /// (`SHADER_INT64` / `SHADER_F64`). The compiler cannot silently widen or
    /// truncate widths because that corrupts host/device buffer round-trips,
    /// so the launch is refused with this error before submission.
    UnsupportedScalar(String),
    /// A buffer element value falls outside the i32 range during upload narrowing.
    /// The upload cannot proceed because the narrowing would silently truncate
    /// the value. Use `Array<i32, N>` for explicit 32-bit GPU storage.
    ValueOutOfI32Range {
        buffer_index: usize,
        element_index: usize,
        value: i64,
    },
    /// A `u64` buffer element value exceeds the u32 lane it is narrowed into
    /// on upload; refused for the same reason as [`GpuError::ValueOutOfI32Range`].
    ValueOutOfU32Range {
        buffer_index: usize,
        element_index: usize,
        value: u64,
    },
    /// The launch cannot be dispatched as sized: the grid exceeds the device's
    /// per-dimension workgroup limit, the dispatch has more threads than a
    /// 32-bit device index can number, a loop bound or range start lies outside
    /// the device's 32-bit signed `int` range, or a buffer's device size
    /// overflows. The reason string says which. It is rejected before dispatch
    /// to avoid wgpu validation failures or a silently truncated uniform.
    GridTooLarge(String),
    /// A gpu binding's handle was used, released or exchanged with no live activation —
    /// the compiled acquire/release pairing went wrong, so the device table is
    /// not trusted to resolve it to the right buffer.
    InactiveHandle(String),
    /// The device fault word could not be read back: the device could not be
    /// waited on or the copy could not be mapped. The reason string says
    /// which. The word stays on the device and is read again at the next look.
    FaultWordUnreadable(String),
}

#[repr(C)]
#[derive(Clone)]
pub struct GpuDeviceInfo {
    pub name: [u8; 256],
    pub name_len: usize,
    pub vendor_id: u32,
    pub device_id: u32,
    /// 0=Other, 1=IntegratedGpu, 2=DiscreteGpu, 3=VirtualGpu, 4=Cpu.
    pub device_type: u8,
    /// 0=Empty, 1=Vulkan, 2=Metal, 3=Dx12, 4=Gl, 5=BrowserWebGpu.
    pub backend: u8,
    pub max_buffer_size: u64,
    pub max_workgroup_size: u32,
    pub max_workgroups_x: u32,
    pub max_workgroups_y: u32,
    pub max_workgroups_z: u32,
}

impl Default for GpuDeviceInfo {
    fn default() -> Self {
        Self {
            name: [0; 256],
            name_len: 0,
            vendor_id: 0,
            device_id: 0,
            device_type: 0,
            backend: 0,
            max_buffer_size: 0,
            max_workgroup_size: 0,
            max_workgroups_x: 0,
            max_workgroups_y: 0,
            max_workgroups_z: 0,
        }
    }
}

pub struct GpuContext {
    pub instance: Instance,
    pub adapter: Adapter,
    pub device: Device,
    pub queue: Queue,
    pub info: RwLock<GpuDeviceInfo>,
    /// Subset of `OPTIONAL_SHADER_FEATURES` actually granted by the adapter
    /// at device creation. Cached so launch sites can refuse kernels that
    /// reference unsupported scalars without re-querying the device.
    pub enabled_shader_features: Features,
    /// The word a kernel's checked integer arithmetic records an overflow in.
    pub fault: FaultWord,
}

/// Optional wgpu features the runtime tries to enable when the adapter
/// reports them as supported. Only features that change the set of WGSL
/// scalars a kernel may use go in here, so the launch-site gate stays
/// focused on type-level correctness.
fn optional_shader_features() -> Features {
    Features::SHADER_INT64 | Features::SHADER_F64 | Features::SHADER_F16 | Features::SUBGROUP
}

/// Builds the wgpu instance both the device path and the availability probe
/// use.
///
/// Honors `WGPU_BACKEND` (e.g. `vulkan`) so headless CI can pin the software
/// Vulkan adapter (Mesa lavapipe). Only the backend selection is taken from the
/// environment; all other options stay at their defaults so this matches
/// `Instance::default()` when no env is set.
fn new_instance() -> Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    if let Some(backends) = wgpu::Backends::from_env() {
        descriptor.backends = backends;
    }
    Instance::new(descriptor)
}

/// Adapter selection shared by the device path and the availability probe, so
/// the probe answers for the same adapter a launch would go on to use.
fn adapter_options() -> wgpu::RequestAdapterOptions<'static, 'static> {
    wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }
}

/// Number of times device creation is attempted before giving up. A shared
/// GPU box can momentarily report the adapter's device as lost (the Metal
/// adapter is recycled between concurrent processes); a fresh instance plus a
/// short backoff almost always recovers on the next attempt.
const DEVICE_CREATION_ATTEMPTS: u32 = 3;

/// Returns true for device-creation errors that are worth retrying because the
/// underlying adapter is in a transient bad state rather than permanently
/// unusable. "Parent device is lost" is the canonical wgpu/Metal message seen
/// when a sibling process recycled the shared device mid-acquisition.
fn is_transient_device_error(message: &str) -> bool {
    message.to_ascii_lowercase().contains("lost")
}

impl GpuContext {
    pub fn new() -> Result<Self, GpuError> {
        let mut last_error = GpuError::NoAdapter;
        for attempt in 0..DEVICE_CREATION_ATTEMPTS {
            match Self::try_new() {
                Ok(context) => return Ok(context),
                Err(GpuError::DeviceCreationFailed(message))
                    if is_transient_device_error(&message)
                        && attempt + 1 < DEVICE_CREATION_ATTEMPTS =>
                {
                    log::warn!(
                        "GPU device creation reported a transient failure ({}); retrying",
                        message
                    );
                    last_error = GpuError::DeviceCreationFailed(message);
                    // Brief, growing backoff: the lost adapter typically
                    // recovers within a few milliseconds once the sibling
                    // process releases it.
                    std::thread::sleep(std::time::Duration::from_millis(
                        50 * u64::from(attempt + 1),
                    ));
                }
                Err(other) => return Err(other),
            }
        }
        Err(last_error)
    }

    fn try_new() -> Result<Self, GpuError> {
        let instance = new_instance();
        let adapter = pollster::block_on(instance.request_adapter(&adapter_options()))
            .map_err(|_| GpuError::NoAdapter)?;

        let required_shader_features = optional_shader_features() & adapter.features();
        // Request the adapter's full limits rather than the conservative
        // downlevel defaults: kernels that capture many buffers (e.g. a Vec3
        // builtin over several arrays) need more than the default 8 storage
        // buffers per stage. `adapter.limits()` can never exceed the device,
        // so this always succeeds.
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Miri GPU Device"),
            required_features: required_shader_features,
            required_limits: adapter.limits(),
            experimental_features: wgpu::ExperimentalFeatures::default(),
            memory_hints: wgpu::MemoryHints::default(),
            trace: wgpu::Trace::Off,
        }))
        .map_err(|err| GpuError::DeviceCreationFailed(err.to_string()))?;

        let enabled_shader_features = device.features() & optional_shader_features();
        let info = build_device_info(&adapter);
        let fault = FaultWord::new(&device);
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            info: RwLock::new(info),
            enabled_shader_features,
            fault,
        })
    }

    pub fn get_info(&self) -> GpuDeviceInfo {
        self.info.read().clone()
    }
}

fn build_device_info(adapter: &Adapter) -> GpuDeviceInfo {
    let adapter_info = adapter.get_info();
    let limits = adapter.limits();

    let mut info = GpuDeviceInfo::default();
    let name_bytes = adapter_info.name.as_bytes();
    let name_len = name_bytes.len().min(255);
    info.name[..name_len].copy_from_slice(&name_bytes[..name_len]);
    info.name_len = name_len;
    info.vendor_id = adapter_info.vendor;
    info.device_id = adapter_info.device;
    info.device_type = encode_device_type(adapter_info.device_type);
    info.backend = encode_backend(adapter_info.backend);
    info.max_buffer_size = limits.max_buffer_size;
    info.max_workgroup_size = limits.max_compute_invocations_per_workgroup;
    info.max_workgroups_x = limits.max_compute_workgroups_per_dimension;
    info.max_workgroups_y = limits.max_compute_workgroups_per_dimension;
    info.max_workgroups_z = limits.max_compute_workgroups_per_dimension;
    info
}

pub fn encode_device_type(device_type: wgpu::DeviceType) -> u8 {
    match device_type {
        wgpu::DeviceType::Other => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::DiscreteGpu => 2,
        wgpu::DeviceType::VirtualGpu => 3,
        wgpu::DeviceType::Cpu => 4,
    }
}

pub fn encode_backend(backend: wgpu::Backend) -> u8 {
    match backend {
        wgpu::Backend::Noop => 0,
        wgpu::Backend::Vulkan => 1,
        wgpu::Backend::Metal => 2,
        wgpu::Backend::Dx12 => 3,
        wgpu::Backend::Gl => 4,
        wgpu::Backend::BrowserWebGpu => 5,
    }
}

pub fn get_gpu_context() -> Result<Arc<GpuContext>, GpuError> {
    GPU_CONTEXT.read().clone().ok_or(GpuError::NotInitialized)
}

/// The current device generation. Runtime buffer tables compare each resident
/// buffer's stored generation against this value; a mismatch means the buffer
/// outlived its device (a reset happened) and must be discarded rather than
/// bound on the new device.
pub fn current_device_generation() -> u64 {
    DEVICE_GENERATION.load(Ordering::SeqCst)
}

/// `pub(crate)` so the inline launch path can lazily initialize the
/// process-wide `GPU_CONTEXT` instead of holding its own. A single shared
/// context is what lets every buffer and kernel operation reach the same
/// device a `forall` dispatch created.
pub(crate) fn init_gpu_context() -> Result<Arc<GpuContext>, GpuError> {
    if let Some(ctx) = GPU_CONTEXT.read().clone() {
        return Ok(ctx);
    }
    let mut slot = GPU_CONTEXT.write();
    // Another thread may have initialized the context between dropping the read
    // lock above and acquiring this write lock; reuse it if so.
    if let Some(ctx) = slot.clone() {
        return Ok(ctx);
    }
    let ctx = Arc::new(GpuContext::new()?);
    *slot = Some(ctx.clone());
    register_shutdown_look();
    Ok(ctx)
}

/// Runs `build` inside a wgpu validation error scope. Any validation error
/// raised while creating shader modules / pipelines is captured and returned
/// as ShaderCompilationFailed instead of escaping to wgpu's uncaptured-error
/// handler (which aborts the process across the extern "C" boundary).
pub(crate) fn with_validation_scope<T>(
    device: &Device,
    build: impl FnOnce() -> T,
) -> Result<T, GpuError> {
    let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let built = build();
    if let Some(err) = pollster::block_on(guard.pop()) {
        return Err(GpuError::ShaderCompilationFailed(err.to_string()));
    }
    Ok(built)
}

/// Initializes the GPU runtime. Returns 1 on success, 0 on failure.
#[no_mangle]
pub extern "C" fn miri_gpu_init() -> u8 {
    match init_gpu_context() {
        Ok(_) => 1,
        Err(err) => {
            log::error!("GPU init failed: {:?}", err);
            0
        }
    }
}

/// Whether this machine can reach a GPU adapter, whether or not a device has
/// been created yet.
///
/// A live context answers immediately: its device proves its adapter. With no
/// context, the adapter is requested on a throwaway instance which is dropped
/// again, so asking the question never creates a device — a program that
/// checks for a GPU and then decides not to use one pays for no device.
fn adapter_is_available() -> bool {
    if GPU_CONTEXT.read().is_some() {
        return true;
    }
    // Read into a local first: the probe below must not run while a read guard
    // is alive, because storing its answer takes the write guard.
    let cached = *ADAPTER_AVAILABLE.read();
    if let Some(available) = cached {
        return available;
    }
    let available = probe_adapter();
    // A concurrent probe may have stored the same answer already; both
    // observed the same adapter, so either write leaves the cache correct.
    *ADAPTER_AVAILABLE.write() = Some(available);
    available
}

/// Requests an adapter purely to learn whether one exists, then drops it.
/// Requesting an adapter creates no device and no queue.
fn probe_adapter() -> bool {
    pollster::block_on(new_instance().request_adapter(&adapter_options())).is_ok()
}

#[no_mangle]
pub extern "C" fn miri_gpu_is_available() -> u8 {
    u8::from(adapter_is_available())
}

/// Drops the current GPU device and queue and invalidates every resident
/// device buffer, then returns the new device generation. The next launch or
/// buffer operation lazily rebuilds a fresh context on the currently active
/// adapter. This is the device-loss / adapter-change recovery entry point:
/// cached `wgpu::Buffer` handles from the old device are keyed to the previous
/// generation and to tables cleared here, so they can never be bound on the
/// replacement device.
///
/// An in-flight launch that already cloned the old context keeps it alive
/// through its `Arc` until it finishes; only work started after the reset sees
/// the fresh device.
#[no_mangle]
pub extern "C" fn miri_gpu_reset_context() -> u64 {
    reset_context()
}

/// [`miri_gpu_reset_context`]. The released context's fault word is looked at
/// first, so an overflow its kernels recorded is reported rather than dropped
/// with the device.
pub fn reset_context() -> u64 {
    // Advance the generation first so a buffer allocated concurrently under the
    // old device is already considered stale by the time the tables are cleared.
    let new_generation = DEVICE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    // Release the device/queue. A lost device is not looked at, and any other
    // is waited on for a bounded time only, so the reset cannot hang; the `Arc`
    // is then dropped and wgpu tears the old device down.
    let released = GPU_CONTEXT.write().take();
    if let Some(ctx) = released {
        if let Err(err) = ctx.fault.look_before_release(&ctx.device, &ctx.queue) {
            log::error!("GPU context reset could not read the fault word: {:?}", err);
        }
    }
    // The reset exists to pick up a changed adapter, so the cached
    // availability answer describes the previous one and must be re-probed.
    ADAPTER_AVAILABLE.write().take();
    crate::device_table::clear_resident();
    crate::buffer::clear_registry();
    new_generation
}

/// # Safety
/// `out` must be a valid writable pointer to `GpuDeviceInfo`.
#[no_mangle]
pub unsafe extern "C" fn miri_gpu_get_info(out: *mut GpuDeviceInfo) -> u8 {
    if out.is_null() {
        return 0;
    }
    match get_gpu_context() {
        Ok(ctx) => {
            *out = ctx.get_info();
            1
        }
        Err(_) => 0,
    }
}

/// Copies the adapter name into `out` (up to `max_len` bytes). Returns
/// the number of bytes written, or 0 on error.
///
/// # Safety
/// `out` must be a valid writable buffer of at least `max_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn miri_gpu_get_device_name(out: *mut u8, max_len: usize) -> usize {
    if out.is_null() || max_len == 0 {
        return 0;
    }
    match get_gpu_context() {
        Ok(ctx) => {
            let info = ctx.info.read();
            let len = info.name_len.min(max_len);
            std::ptr::copy_nonoverlapping(info.name.as_ptr(), out, len);
            len
        }
        Err(_) => 0,
    }
}

#[no_mangle]
pub extern "C" fn miri_gpu_max_buffer_size() -> u64 {
    match get_gpu_context() {
        Ok(ctx) => ctx.info.read().max_buffer_size,
        Err(_) => 0,
    }
}

/// Blocks until all submitted GPU work is complete, then ends the program if a
/// kernel recorded an integer overflow. The fault word's copy rides on the same
/// wait.
#[no_mangle]
pub extern "C" fn miri_gpu_sync() {
    if let Ok(ctx) = get_gpu_context() {
        if let Err(err) = ctx.fault.sync(&ctx.device, &ctx.queue) {
            log::error!("miri_gpu_sync failed: {:?}", err);
        }
    }
}

/// Drains pending work and looks at the fault word for the last time. The
/// context itself outlives the call because `OnceCell` has no removal API;
/// reuse remains safe.
#[no_mangle]
pub extern "C" fn miri_gpu_shutdown() {
    if let Ok(ctx) = get_gpu_context() {
        if let Err(err) = ctx.fault.look_before_release(&ctx.device, &ctx.queue) {
            log::error!("miri_gpu_shutdown could not read the fault word: {:?}", err);
        }
    }
}

/// Serializes this crate's unit tests that create, observe, or reset the
/// process-wide context.
#[cfg(test)]
pub(crate) static CONTEXT_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::{init_gpu_context, is_transient_device_error, reset_context, CONTEXT_TEST_LOCK};

    #[test]
    fn a_reset_reports_the_overflow_the_released_context_recorded() {
        let _serialize = CONTEXT_TEST_LOCK.lock();
        let Ok(ctx) = init_gpu_context() else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        ctx.fault.record_overflow_for_test(&ctx.queue);
        drop(ctx);
        let reset = std::panic::catch_unwind(reset_context);
        assert!(reset.is_err(), "the reset must raise the recorded overflow");
    }

    #[test]
    fn parent_device_lost_is_transient() {
        assert!(is_transient_device_error("Parent device is lost"));
    }

    #[test]
    fn device_lost_message_is_transient_regardless_of_case() {
        assert!(is_transient_device_error(
            "Device LOST while creating queue"
        ));
    }

    #[test]
    fn unrelated_failure_is_not_transient() {
        assert!(!is_transient_device_error(
            "requested features not supported by adapter"
        ));
    }
}
