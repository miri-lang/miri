// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! JSON manifest emitter for web-gpu bundles.
//!
//! Produces a JSON manifest consumable by the runtime driver in `assets/web/miri-gpu.js`.
//! The manifest describes all buffers, kernels, and animation parameters.

use serde::Serialize;

/// Manifest schema matching the runtime's expectations.
#[derive(Debug, Clone, Serialize)]
pub struct Manifest {
    pub name: String,
    pub canvas: CanvasSpec,
    pub buffers: Vec<BufferSpec>,
    pub seed: Vec<KernelSpec>,
    #[serde(rename = "framePasses", skip_serializing_if = "Vec::is_empty")]
    pub frame_passes: Vec<FrameStepSpec>,
    pub paint: String,
    #[serde(rename = "paintMode", skip_serializing_if = "Option::is_none")]
    pub paint_mode: Option<String>,
}

/// One step of a frame, in the order the frame runs them.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum FrameStepSpec {
    /// A kernel to dispatch.
    Pass(Box<KernelSpec>),
    /// Two buffers to exchange: every later pass, of this frame and of the
    /// next ones, finds under each name what the other one held.
    Swap { swap: [String; 2] },
}

#[derive(Debug, Clone, Serialize)]
pub struct CanvasSpec {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct BufferSpec {
    pub name: String,
    #[serde(rename = "elemType")]
    pub elem_type: String,
    pub length: u32,
    #[serde(rename = "initialData")]
    pub initial_data: Option<Vec<serde_json::Value>>,
    /// The bytes between consecutive elements of a buffer of vectors or
    /// structs; absent for a buffer of numbers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stride: Option<u32>,
    /// Every number an element of a buffer of vectors or structs holds, at its
    /// byte offset; absent for a buffer of numbers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lanes: Option<Vec<LaneSpec>>,
}

/// One number of a buffer element: the fields and components reaching it,
/// its type, and its byte offset in the element.
#[derive(Debug, Clone, Serialize)]
pub struct LaneSpec {
    pub name: String,
    pub ty: String,
    pub offset: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct InputFieldSpec {
    pub name: String,
    pub ty: String,
    pub offset: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct KernelSpec {
    #[serde(rename = "entryPoint")]
    pub entry_point: String,
    pub wgsl: String,
    pub workgroups: [u32; 3],
    pub bindings: Vec<BindingSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<InputFieldSpec>>,
    /// WGSL-line → Miri-line map for source highlighting. Omitted when empty:
    /// in a release build, or when the original source was unavailable at
    /// bundle time.
    #[serde(rename = "sourceMap", skip_serializing_if = "Vec::is_empty")]
    pub source_map: Vec<SourceMapEntry>,
}

/// One entry of a kernel's WGSL → Miri source map. Both lines are 1-based:
/// `wgsl` into the kernel's `wgsl` text, `miri` into the displayed Miri source.
#[derive(Debug, Clone, Serialize)]
pub struct SourceMapEntry {
    pub wgsl: u32,
    pub miri: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct BindingSpec {
    pub name: String,
    pub access: String, // "read" or "read_write"
    /// Whether this pass writes the buffer. `access` is only the WGSL storage
    /// qualifier and is forced to `read_write` for atomic buffers, so a tool
    /// that needs the pass's real data flow reads this instead.
    pub writes: bool,
}

/// How a bundle's manifest is written. The web driver reads neither the
/// indentation nor the source map, so a release build's manifest is compact
/// and leaves the map out; a debug build's is indented and keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestStyle {
    /// Indented, with each kernel's source map.
    Debug,
    /// Compact, without source maps.
    Release,
}

impl ManifestStyle {
    /// The style of a build: release when `release` is set, debug otherwise.
    pub fn of_build(release: bool) -> Self {
        if release {
            Self::Release
        } else {
            Self::Debug
        }
    }

    /// Whether each kernel carries its WGSL-line to Miri-line map.
    pub fn keeps_source_maps(self) -> bool {
        match self {
            Self::Debug => true,
            Self::Release => false,
        }
    }
}

impl Manifest {
    /// Serialize the manifest to JSON string, in `style`.
    pub fn to_json(&self, style: ManifestStyle) -> Result<String, serde_json::Error> {
        match style {
            ManifestStyle::Debug => serde_json::to_string_pretty(self),
            ManifestStyle::Release => serde_json::to_string(self),
        }
    }
}
