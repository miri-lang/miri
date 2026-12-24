// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The reference interpreter's way into the runtime library: the library
//! loaded as a dynamic library, and each entry point called through a
//! trampoline compiled for its signature.
//!
//! The signature is the one codegen builds at a call site, each parameter
//! the word [`translate_type`] gives its operand's MIR type, so the
//! interpreter passes every argument in the register and at the width
//! compiled code does. A trampoline takes the
//! entry point's address, an array of argument words and a slot for the
//! result word; it loads each word at its parameter's type, makes the call
//! and stores the result. One trampoline serves every entry point of one
//! shape.

use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::path::Path;

use cranelift_codegen::ir::{
    types, AbiParam, InstBuilder, MemFlagsData, Signature, Type, UserFuncName,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, Linkage, Module};

use super::translate_type;
use crate::ast::types::{Type as MiriType, TypeKind};
use crate::mir::interpret::RuntimeCalls;

/// A signature's shape: its parameter types and its result type.
type Shape = (Vec<Type>, Option<Type>);

/// A compiled trampoline: `(target, args, result)`.
type Trampoline = unsafe extern "C" fn(*const u8, *const u64, *mut u64);

/// The runtime library, loaded, with the trampolines built so far.
///
/// The library stays loaded until the process exits, as a linked runtime
/// does: loading it registers the handlers a compiled program's exit runs,
/// its leak check among them, and glibc runs a library's exit handlers when
/// the library is closed. Closing it when the shim is dropped would run the
/// leak check at the end of every interpreted run, before a stopped run's
/// stop is reported, and end the process on what the stop left alive.
pub struct RuntimeShim {
    library: *mut c_void,
    module: JITModule,
    trampolines: HashMap<Shape, Trampoline>,
}

impl RuntimeShim {
    /// The runtime library at `path`.
    pub fn load(path: &Path) -> Result<Self, String> {
        let spelled = CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| format!("the runtime path {} holds a NUL", path.display()))?;
        // SAFETY: `spelled` is a NUL-terminated path; dlopen reads it only.
        let library = unsafe { libc::dlopen(spelled.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if library.is_null() {
            return Err(format!(
                "the runtime library {} does not load",
                path.display()
            ));
        }
        let builder = JITBuilder::new(default_libcall_names()).map_err(|e| e.to_string())?;
        Ok(RuntimeShim {
            library,
            module: JITModule::new(builder),
            trampolines: HashMap::new(),
        })
    }

    /// The address of the entry point `name` in the loaded library.
    fn entry(&self, name: &str) -> Result<*const u8, String> {
        let spelled = CString::new(name).map_err(|_| format!("`{name}` holds a NUL"))?;
        // SAFETY: the library handle is live for `self`'s life; dlsym only reads.
        let address = unsafe { libc::dlsym(self.library, spelled.as_ptr()) };
        if address.is_null() {
            return Err(format!("the runtime library exports no `{name}`"));
        }
        Ok(address.cast())
    }

    /// The trampoline for `shape`, compiled on first use.
    fn trampoline(&mut self, shape: &Shape) -> Result<Trampoline, String> {
        if let Some(trampoline) = self.trampolines.get(shape) {
            return Ok(*trampoline);
        }
        let compiled = compile_trampoline(&mut self.module, shape)?;
        self.trampolines.insert(shape.clone(), compiled);
        Ok(compiled)
    }
}

impl RuntimeCalls for RuntimeShim {
    fn call(
        &mut self,
        name: &str,
        args: &[(u64, &MiriType)],
        result: &MiriType,
    ) -> Result<Option<u64>, String> {
        let pointer = self.module.target_config().pointer_type();
        let params = (args.iter())
            .map(|(_, ty)| translate_type(ty, pointer))
            .collect();
        let returns = (result.kind != TypeKind::Void).then(|| translate_type(result, pointer));
        let words: Vec<u64> = args.iter().map(|(word, _)| *word).collect();
        self.call_shaped(name, (params, returns), &words)
    }

    fn call_words(
        &mut self,
        name: &str,
        args: &[u64],
        returns: bool,
    ) -> Result<Option<u64>, String> {
        let pointer = self.module.target_config().pointer_type();
        let shape: Shape = (vec![pointer; args.len()], returns.then_some(pointer));
        self.call_shaped(name, shape, args)
    }
}

impl RuntimeShim {
    /// Makes the call `name` with `args` through the trampoline for `shape`.
    fn call_shaped(
        &mut self,
        name: &str,
        shape: Shape,
        args: &[u64],
    ) -> Result<Option<u64>, String> {
        let target = self.entry(name)?;
        let trampoline = self.trampoline(&shape)?;
        let mut result = 0u64;
        // SAFETY: the trampoline was compiled for exactly this shape, `args`
        // holds one word per parameter, and `target` is the entry point the
        // shape was stated for.
        unsafe { trampoline(target, args.as_ptr(), &mut result) };
        Ok(shape.1.map(|_| result))
    }
}

/// Compiles the trampoline for `shape` into `module`.
fn compile_trampoline(
    module: &mut JITModule,
    (params, result): &Shape,
) -> Result<Trampoline, String> {
    let pointer = module.target_config().pointer_type();
    let call_conv = module.target_config().default_call_conv;
    let mut outer = Signature::new(call_conv);
    outer.params.extend([AbiParam::new(pointer); 3]);
    let mut inner = Signature::new(call_conv);
    inner
        .params
        .extend(params.iter().map(|ty| AbiParam::new(*ty)));
    inner
        .returns
        .extend(result.iter().map(|ty| AbiParam::new(*ty)));

    let name = format!(
        "miri_interp_trampoline_{}",
        module.declarations().get_functions().count()
    );
    let id = (module.declare_function(&name, Linkage::Local, &outer)).map_err(|e| e.to_string())?;
    let mut context = module.make_context();
    context.func.signature = outer;
    context.func.name = UserFuncName::user(0, id.as_u32());
    let frontend = module.isa().frontend_config();
    let mut builder_context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
    let block = builder.create_block();
    builder.append_block_params_for_function_params(block);
    builder.switch_to_block(block);
    builder.seal_block(block);
    let [target, args, slot] = <[_; 3]>::try_from(builder.block_params(block).to_vec())
        .map_err(|_| "a trampoline takes three parameters".to_string())?;
    let flags = MemFlagsData::trusted();
    let loaded: Vec<_> = (params.iter().enumerate())
        .map(|(position, ty)| builder.ins().load(*ty, flags, args, (position * 8) as i32))
        .collect();
    let callee = builder.import_signature(inner);
    let call = builder.ins().call_indirect(callee, target, &loaded);
    if let Some(&returned) = builder.inst_results(call).first() {
        let word = widen(&mut builder, returned, result.unwrap_or(types::I64));
        builder.ins().store(flags, word, slot, 0);
    }
    builder.ins().return_(&[]);
    builder.finalize(frontend);
    (module.define_function(id, &mut context)).map_err(|e| e.to_string())?;
    module.clear_context(&mut context);
    module.finalize_definitions().map_err(|e| e.to_string())?;
    let address = module.get_finalized_function(id);
    // SAFETY: the function at `address` was compiled with the `Trampoline`
    // signature above.
    Ok(unsafe { std::mem::transmute::<*const u8, Trampoline>(address) })
}

/// `value`, of type `ty`, as a 64-bit word: a narrower integer extended, a
/// float stored as its bits, a word left as it is.
fn widen(
    builder: &mut FunctionBuilder,
    value: cranelift_codegen::ir::Value,
    ty: Type,
) -> cranelift_codegen::ir::Value {
    if ty == types::F64 {
        return builder
            .ins()
            .bitcast(types::I64, MemFlagsData::new(), value);
    }
    if ty == types::F32 {
        let bits = builder
            .ins()
            .bitcast(types::I32, MemFlagsData::new(), value);
        return builder.ins().uextend(types::I64, bits);
    }
    if [types::I8, types::I16, types::I32].contains(&ty) {
        return builder.ins().uextend(types::I64, value);
    }
    value
}
