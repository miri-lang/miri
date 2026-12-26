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
//!
//! The way back is a callback: a function the runtime calls as it calls a
//! function compiled code hands it, of pointer-sized words. It stores the
//! words it is called with in its frame, in order, hands their address and
//! its tag to the interpreter's entry, and answers what the entry answers,
//! narrowed to the width the runtime reads. One is compiled per entry, tag
//! and shape.
//!
//! A walk over an element's layout (an optional held as its bytes, matched
//! field by field) re-enters nothing: it is compiled from the layout by the
//! emitter that builds the compiled program's thunk for it, once per role
//! and layout.

use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::path::Path;

use cranelift_codegen::ir::{
    types, AbiParam, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, Type,
    UserFuncName, Value,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{default_libcall_names, Linkage, Module};

use super::translate_type;
use super::value_identity_thunks::emit_identity_walk;
use crate::ast::types::{Type as MiriType, TypeKind};
use crate::mir::interpret::{CallbackEntry, CallbackShape, EntryPoint, RuntimeCalls, Trampoline};
use crate::mir::type_facts::{CallbackAnswer, CallbackRole, ValueLayout};
use crate::runtime_fns::rt;

/// A signature's shape: its parameter types and its result type.
type Shape = (Vec<Type>, Option<Type>);

/// What a callback is compiled for: its entry's address, its tag and its
/// shape.
type CallbackKey = (usize, u64, CallbackShape);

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
    callbacks: HashMap<CallbackKey, u64>,
    walks: HashMap<(CallbackRole, ValueLayout), u64>,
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
            callbacks: HashMap::new(),
            walks: HashMap::new(),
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
        let types: Vec<&MiriType> = args.iter().map(|(_, ty)| *ty).collect();
        let words: Vec<u64> = args.iter().map(|(word, _)| *word).collect();
        let entry = self.prepare(name, self.typed_shape(&types, result))?;
        // SAFETY: the entry point was prepared for exactly these argument
        // types, one word each.
        Ok(unsafe { entry.call(&words) })
    }

    fn call_words(
        &mut self,
        name: &str,
        args: &[u64],
        returns: bool,
    ) -> Result<Option<u64>, String> {
        let entry = self.prepare(name, self.word_shape(args.len(), returns))?;
        // SAFETY: the entry point was prepared for one pointer-sized word per
        // argument.
        Ok(unsafe { entry.call(args) })
    }

    fn entry_point(
        &mut self,
        name: &str,
        args: &[&MiriType],
        result: &MiriType,
    ) -> Result<Option<EntryPoint>, String> {
        self.prepare(name, self.typed_shape(args, result)).map(Some)
    }

    fn word_entry_point(
        &mut self,
        name: &str,
        words: usize,
        returns: bool,
    ) -> Result<Option<EntryPoint>, String> {
        self.prepare(name, self.word_shape(words, returns))
            .map(Some)
    }

    fn live_block_query(&mut self) -> Result<Option<EntryPoint>, String> {
        // The query answers a `bool`, which only its low byte carries: the
        // trampoline reads it as a byte and widens it with zeros.
        let pointer = self.module.target_config().pointer_type();
        let shape = (vec![pointer], Some(types::I8));
        self.prepare(rt::GUARD_IS_LIVE, shape).map(Some)
    }

    fn callback(
        &mut self,
        entry: CallbackEntry,
        tag: u64,
        shape: CallbackShape,
    ) -> Result<u64, String> {
        let key = (entry as usize, tag, shape);
        if let Some(address) = self.callbacks.get(&key) {
            return Ok(*address);
        }
        let address = compile_callback(&mut self.module, key)? as u64;
        self.callbacks.insert(key, address);
        Ok(address)
    }

    fn layout_walk(&mut self, role: CallbackRole, layout: &ValueLayout) -> Result<u64, String> {
        let key = (role, layout.clone());
        if let Some(address) = self.walks.get(&key) {
            return Ok(*address);
        }
        let address = compile_walk(&mut self.module, role, layout)? as u64;
        self.walks.insert(key, address);
        Ok(address)
    }
}

impl RuntimeShim {
    /// The shape of a call with arguments of the types `args` and a result
    /// of type `result`, each the word [`translate_type`] gives it.
    fn typed_shape(&self, args: &[&MiriType], result: &MiriType) -> Shape {
        let pointer = self.module.target_config().pointer_type();
        let params = (args.iter())
            .map(|ty| translate_type(ty, pointer))
            .collect();
        let returns = (result.kind != TypeKind::Void).then(|| translate_type(result, pointer));
        (params, returns)
    }

    /// The shape of a call of `words` pointer-sized words, returning one
    /// when `returns`.
    fn word_shape(&self, words: usize, returns: bool) -> Shape {
        let pointer = self.module.target_config().pointer_type();
        (vec![pointer; words], returns.then_some(pointer))
    }

    /// The entry point `name`, called through the trampoline for `shape`.
    fn prepare(&mut self, name: &str, shape: Shape) -> Result<EntryPoint, String> {
        let target = self.entry(name)?;
        let trampoline = self.trampoline(&shape)?;
        // SAFETY: the trampoline was compiled for exactly this shape, and
        // `target` is the entry point the shape was stated for.
        Ok(unsafe { EntryPoint::new(trampoline, target, shape.1.is_some()) })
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
    let address = compile_function(module, "trampoline", outer, |builder, outer_params| {
        let [target, args, slot] = <[_; 3]>::try_from(outer_params)
            .map_err(|_| "a trampoline takes three parameters".to_string())?;
        let flags = MemFlagsData::trusted();
        let loaded: Vec<_> = (params.iter().enumerate())
            .map(|(position, ty)| builder.ins().load(*ty, flags, args, (position * 8) as i32))
            .collect();
        let callee = builder.import_signature(inner);
        let call = builder.ins().call_indirect(callee, target, &loaded);
        if let Some(&returned) = builder.inst_results(call).first() {
            let word = widen(builder, returned, result.unwrap_or(types::I64));
            builder.ins().store(flags, word, slot, 0);
        }
        Ok(Vec::new())
    })?;
    // SAFETY: the function at `address` was compiled with the `Trampoline`
    // signature above.
    Ok(unsafe { std::mem::transmute::<*const u8, Trampoline>(address) })
}

/// Compiles the callback `key` names into `module`: a function of its
/// shape's words, each pointer-sized, that stores them in its frame in order,
/// calls the entry with its tag and their address, and answers what the
/// entry answers, narrowed to the shape's answer.
fn compile_callback(
    module: &mut JITModule,
    (entry, tag, shape): CallbackKey,
) -> Result<*const u8, String> {
    let pointer = module.target_config().pointer_type();
    let call_conv = module.target_config().default_call_conv;
    let answer = answer_type(shape.answer, pointer);
    let mut outer = Signature::new(call_conv);
    outer
        .params
        .extend((0..shape.words).map(|_| AbiParam::new(pointer)));
    outer.returns.extend(answer.map(AbiParam::new));
    let mut inner = Signature::new(call_conv);
    inner
        .params
        .extend([AbiParam::new(types::I64), AbiParam::new(pointer)]);
    inner.returns.push(AbiParam::new(types::I64));
    compile_function(module, "callback", outer, |builder, params| {
        let word = pointer.bytes();
        let size = u32::try_from(shape.words.max(1))
            .ok()
            .and_then(|words| words.checked_mul(word))
            .ok_or_else(|| {
                format!(
                    "a callback of {} words spans more than a frame",
                    shape.words
                )
            })?;
        let frame = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            size,
            word.trailing_zeros() as u8,
        ));
        for (position, param) in params.into_iter().enumerate() {
            let offset = i32::try_from(position as u32 * word).map_err(|e| e.to_string())?;
            builder.ins().stack_store(pointer, param, frame, offset);
        }
        let held = builder.ins().stack_addr(pointer, frame, 0);
        let tag = builder.ins().iconst(types::I64, tag as i64);
        let callee = builder.ins().iconst(pointer, entry as i64);
        let signature = builder.import_signature(inner);
        let call = builder.ins().call_indirect(signature, callee, &[tag, held]);
        let answered = builder.inst_results(call)[0];
        Ok(answer
            .map(|ty| match ty == types::I64 {
                true => answered,
                false => builder.ins().ireduce(ty, answered),
            })
            .into_iter()
            .collect())
    })
}

/// Compiles the walk `role` over values laid out as `layout` into `module`:
/// a function of one address per value the role hands it, answering what
/// the role answers, its body built by the emitter of the compiled
/// program's thunk.
fn compile_walk(
    module: &mut JITModule,
    role: CallbackRole,
    layout: &ValueLayout,
) -> Result<*const u8, String> {
    let pointer = module.target_config().pointer_type();
    let mut signature = Signature::new(module.target_config().default_call_conv);
    signature
        .params
        .extend((0..role.arity()).map(|_| AbiParam::new(pointer)));
    signature
        .returns
        .extend(answer_type(role.answer(), pointer).map(AbiParam::new));
    compile_function(module, "walk", signature, |builder, params| {
        let answer = emit_identity_walk(builder, role, &params, layout);
        answer.map(|value| vec![value]).map_err(|e| e.to_string())
    })
}

/// The Cranelift type a callback answering `answer` returns, on a target
/// whose pointer is `pointer`.
fn answer_type(answer: CallbackAnswer, pointer: Type) -> Option<Type> {
    match answer {
        CallbackAnswer::Nothing => None,
        CallbackAnswer::Word => Some(pointer),
        CallbackAnswer::Byte => Some(types::I8),
        CallbackAnswer::Int64 => Some(types::I64),
    }
}

/// Compiles a function of `signature` into `module`, its one block filled
/// by `emit` from the function's parameters and returning what `emit`
/// answers, and hands back its address.
fn compile_function(
    module: &mut JITModule,
    kind: &str,
    signature: Signature,
    emit: impl FnOnce(&mut FunctionBuilder, Vec<Value>) -> Result<Vec<Value>, String>,
) -> Result<*const u8, String> {
    let name = format!(
        "miri_interp_{kind}_{}",
        module.declarations().get_functions().count()
    );
    let id =
        (module.declare_function(&name, Linkage::Local, &signature)).map_err(|e| e.to_string())?;
    let mut context = module.make_context();
    context.func.signature = signature;
    context.func.name = UserFuncName::user(0, id.as_u32());
    let frontend = module.isa().frontend_config();
    let mut builder_context = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut builder_context);
    let block = builder.create_block();
    builder.append_block_params_for_function_params(block);
    builder.switch_to_block(block);
    builder.seal_block(block);
    let params = builder.block_params(block).to_vec();
    let returned = emit(&mut builder, params)?;
    builder.ins().return_(&returned);
    builder.finalize(frontend);
    (module.define_function(id, &mut context)).map_err(|e| e.to_string())?;
    module.clear_context(&mut context);
    module.finalize_definitions().map_err(|e| e.to_string())?;
    Ok(module.get_finalized_function(id))
}

/// `value`, of type `ty`, as a 64-bit word: a narrower integer extended, a
/// float stored as its bits, a word left as it is.
fn widen(builder: &mut FunctionBuilder, value: Value, ty: Type) -> Value {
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
