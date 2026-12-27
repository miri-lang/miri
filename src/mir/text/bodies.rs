// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a whole body.
//!
//! ```text
//! body      := body name model args n [source n] '{' header* local* table_def* block* '}'
//! model     := cpu | async | gpu_kernel | gpu_device
//! header    := signature '{' sig_item* '}' | generics '{' gen_item* '}'
//!            | captures '{' cap_item* '}' | gpu '{' gpu_item* '}'
//! sig_item  := out flags | storage_read_write flags | kept flags | written flags
//!            | receiver local | allocator local | lends_result
//!            | lends_through local '[' n, … ']'
//! gen_item  := instance type | type_params names | open names | bound names
//! cap_item  := closure '(' symbol ')' | env '[' local, … ']' | lent '[' local, … ']'
//! gpu_item  := workgroup sizes | grid sizes | extent sizes | needs '[' capability, … ']' | frame_step
//!            | keys n '[' n "…", … ']'
//! local     := let local ':' type local_fact*
//! local_fact:= name "…" | user | gpu
//!            | storage (shared | global | constant | private | uniform | storage)
//!            | handle n | borrowed_handle
//!            | uniform (loop_bound | range_start) | flag (stale n | drop local) | holds local
//! table_def := table n ':' '<' type '>' '[' leaf, … ']'      (see `tables.rs`)
//! block     := block_name [cleanup] ':' '{' (statement ';')* [terminator] '}'
//! flags     := '[' (0 | 1), … ']'
//! ```
//!
//! The types a body's layout and reference-counting authorities answer from
//! are the program's, not the body's: the parser hands every body the one
//! table it is given.

use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

use crate::error::source::SourceId;
use crate::error::syntax::Span;
use crate::mir::backend::gpu::{
    BackendMetadata, FrameKey, FrameKeyboard, GpuBodyMetadata, GpuCapability,
};
use crate::mir::block::BasicBlockData;
use crate::mir::body::DeviceHandleId;
use crate::mir::body::{
    BindingResidency, Body, Captures, ExecutionModel, FlagOf, Generics, LaunchUniform, LocalDecl,
    Signature, StorageClass,
};
use crate::mir::constant_table::ConstantTable;
use crate::mir::place::Local;
use crate::mir::rc::RcClassifier;
use crate::type_checker::utils::ResourceTypes;

use super::lexer::{Cursor, RuntimeLookup, Token};
use super::places::{quoted, read_count, read_local, read_quoted};
use super::statements::{cleared_statement, read_block, read_statement, write_statement_kind};
use super::tables::{read_entry, SpanFreeTables, TableSection};
use super::terminators::{read_terminator, terminator_without_spans, write_terminator_kind};
use super::types::{read_type, without_spans, write_type, Unprintable};
use super::ParseError;

/// The execution models, by the word that spells each.
const MODELS: [(&str, ExecutionModel); 4] = [
    ("cpu", ExecutionModel::Cpu),
    ("async", ExecutionModel::Async),
    ("gpu_kernel", ExecutionModel::GpuKernel),
    ("gpu_device", ExecutionModel::GpuDevice),
];

/// The storage classes other than the stack, by the word that spells each.
const STORAGE: [(&str, StorageClass); 6] = [
    ("shared", StorageClass::GpuShared),
    ("global", StorageClass::GpuGlobal),
    ("constant", StorageClass::GpuConstant),
    ("private", StorageClass::GpuPrivate),
    ("uniform", StorageClass::UniformBuffer),
    ("storage", StorageClass::StorageBuffer),
];

/// The device capabilities, by the word that spells each.
const CAPABILITIES: [(&str, GpuCapability); 5] = [
    ("shared_memory", GpuCapability::SharedMemory),
    ("atomic_i32", GpuCapability::AtomicInt32),
    ("atomic_i64", GpuCapability::AtomicInt64),
    ("atomic_float", GpuCapability::AtomicFloat),
    ("subgroups", GpuCapability::SubgroupOperations),
];

/// The program-wide tables every parsed body answers its layout and
/// reference-counting questions from.
pub struct ProgramTables {
    pub rc_classifier: RcClassifier,
    pub resource_types: Rc<ResourceTypes>,
}

/// `body`, named `name`, in the text form.
pub fn print_body(name: &str, body: &Body) -> Result<String, Unprintable> {
    let mut out = String::new();
    let model = (MODELS.iter())
        .find(|(_, m)| *m == body.execution_model)
        .map_or("cpu", |(w, _)| w);
    out.push_str(&format!(
        "body {} {model} args {}",
        quoted(name),
        body.arg_count
    ));
    if let Some(source) = body.source {
        out.push_str(&format!(" source {}", source.index()));
    }
    out.push_str(" {\n");
    write_signature(&mut out, &body.signature);
    write_generics(&mut out, &body.generics)?;
    write_captures(&mut out, &body.captures);
    write_gpu_metadata(&mut out, body.backend_metadata.as_ref());
    for (index, decl) in body.local_decls.iter().enumerate() {
        write_local(&mut out, index, decl)?;
    }
    let section = TableSection::of(body);
    section.write(&mut out)?;
    for (index, block) in body.basic_blocks.iter().enumerate() {
        write_block(&mut out, index, block, &section)?;
    }
    out.push_str("}\n");
    Ok(out)
}

fn write_bools(out: &mut String, word: &str, values: &[bool]) {
    if values.is_empty() {
        return;
    }
    let bits: Vec<&str> = values.iter().map(|b| if *b { "1" } else { "0" }).collect();
    out.push_str(&format!("    {word} [{}]\n", bits.join(", ")));
}

fn write_signature(out: &mut String, signature: &Signature) {
    let Signature {
        out_params,
        storage_read_write,
        kept_params,
        receiver,
        lends_result,
        param_written,
        allocator,
        lent_value_params,
    } = signature;
    out.push_str("  signature {\n");
    write_bools(out, "out", out_params);
    write_bools(out, "storage_read_write", storage_read_write);
    write_bools(out, "kept", kept_params);
    write_bools(out, "written", param_written);
    if let Some(receiver) = receiver {
        out.push_str(&format!("    receiver _{}\n", receiver.0));
    }
    if let Some(allocator) = allocator {
        out.push_str(&format!("    allocator _{}\n", allocator.0));
    }
    if *lends_result {
        out.push_str("    lends_result\n");
    }
    for (param, lent) in lent_value_params {
        let positions: Vec<String> = lent.iter().map(usize::to_string).collect();
        let line = format!(
            "    lends_through _{} [{}]\n",
            param.0,
            positions.join(", ")
        );
        out.push_str(&line);
    }
    out.push_str("  }\n");
}

/// `names` sorted, so a set prints the same every time.
fn write_names(out: &mut String, word: &str, names: &HashSet<String>) {
    if names.is_empty() {
        return;
    }
    let mut sorted: Vec<&String> = names.iter().collect();
    sorted.sort();
    let quoted: Vec<String> = sorted.iter().map(|n| quoted(n)).collect();
    out.push_str(&format!("    {word} [{}]\n", quoted.join(", ")));
}

fn write_generics(out: &mut String, generics: &Generics) -> Result<(), Unprintable> {
    out.push_str("  generics {\n");
    if let Some(instance) = &generics.instance {
        out.push_str("    instance ");
        write_type(out, instance)?;
        out.push('\n');
    }
    write_names(out, "type_params", &generics.type_params);
    write_names(out, "open", &generics.open_params);
    write_names(out, "bound", &generics.bound_params);
    out.push_str("  }\n");
    Ok(())
}

/// `locals` as `_N` comma-separated in brackets, sorted when `sort`.
fn locals_list(locals: impl IntoIterator<Item = Local>, sort: bool) -> String {
    let mut locals: Vec<usize> = locals.into_iter().map(|l| l.0).collect();
    if sort {
        locals.sort_unstable();
    }
    let spelled: Vec<String> = locals.iter().map(|l| format!("_{l}")).collect();
    format!("[{}]", spelled.join(", "))
}

fn write_captures(out: &mut String, captures: &Captures) {
    out.push_str("  captures {\n");
    if let Some(closure) = &captures.closure {
        out.push_str("    closure (");
        crate::mir::symbol::text::write_symbol(out, closure);
        out.push_str(")\n");
    }
    if !captures.env_capture_locals.is_empty() {
        out.push_str(&format!(
            "    env {}\n",
            locals_list(captures.env_capture_locals.iter().copied(), false)
        ));
    }
    if !captures.lent.is_empty() {
        out.push_str(&format!(
            "    lent {}\n",
            locals_list(captures.lent.iter().copied(), true)
        ));
    }
    out.push_str("  }\n");
}

fn write_sizes(out: &mut String, word: &str, sizes: Option<[u32; 3]>) {
    if let Some([x, y, z]) = sizes {
        out.push_str(&format!("    {word} [{x}, {y}, {z}]\n"));
    }
}

fn write_gpu_metadata(out: &mut String, metadata: Option<&BackendMetadata>) {
    let Some(BackendMetadata::Gpu(gpu)) = metadata else {
        return;
    };
    out.push_str("  gpu {\n");
    write_sizes(out, "workgroup", gpu.workgroup_size);
    write_sizes(out, "grid", gpu.grid_size);
    write_sizes(out, "extent", gpu.logical_extent);
    if !gpu.required_capabilities.is_empty() {
        let words: Vec<&str> = (gpu.required_capabilities.iter())
            .map(|c| {
                CAPABILITIES
                    .iter()
                    .find(|(_, x)| x == c)
                    .map_or("shared_memory", |(w, _)| w)
            })
            .collect();
        out.push_str(&format!("    needs [{}]\n", words.join(", ")));
    }
    if gpu.is_frame_step {
        out.push_str("    frame_step\n");
    }
    if let Some(keyboard) = &gpu.frame_keyboard {
        let keys: Vec<String> = (keyboard.keys.iter())
            .map(|key| format!("{} {}", key.bit, quoted(&key.name)))
            .collect();
        out.push_str(&format!(
            "    keys {} [{}]\n",
            keyboard.words,
            keys.join(", ")
        ));
    }
    out.push_str("  }\n");
}

fn write_local(out: &mut String, index: usize, decl: &LocalDecl) -> Result<(), Unprintable> {
    out.push_str(&format!("  let _{index}: "));
    write_type(out, &decl.ty)?;
    if let Some(name) = &decl.name {
        out.push_str(&format!(" name {}", quoted(name)));
    }
    if decl.is_user_variable {
        out.push_str(" user");
    }
    if decl.residency == BindingResidency::Gpu {
        out.push_str(" gpu");
    }
    let storage = match decl.storage_class {
        StorageClass::Stack => None,
        StorageClass::GpuShared
        | StorageClass::GpuGlobal
        | StorageClass::GpuConstant
        | StorageClass::GpuPrivate
        | StorageClass::UniformBuffer
        | StorageClass::StorageBuffer => STORAGE.iter().find(|(_, c)| *c == decl.storage_class),
    };
    if let Some((word, _)) = storage {
        out.push_str(&format!(" storage {word}"));
    }
    if let Some(handle) = decl.device_handle {
        out.push_str(&format!(" handle {}", handle.0));
    }
    if decl.device_handle_borrowed {
        out.push_str(" borrowed_handle");
    }
    match decl.launch_uniform {
        Some(LaunchUniform::LoopBound) => out.push_str(" uniform loop_bound"),
        Some(LaunchUniform::RangeStart) => out.push_str(" uniform range_start"),
        None => {}
    }
    match decl.flag_of {
        Some(FlagOf::Stale(handle)) => out.push_str(&format!(" flag stale {}", handle.0)),
        Some(FlagOf::Drop(local)) => out.push_str(&format!(" flag drop _{}", local.0)),
        None => {}
    }
    if let Some(holds) = decl.holds_for {
        out.push_str(&format!(" holds _{}", holds.0));
    }
    if decl.is_walking_index {
        out.push_str(" walking_index");
    }
    if decl.is_thread_index_widening {
        out.push_str(" thread_index_widening");
    }
    out.push('\n');
    Ok(())
}

fn write_block(
    out: &mut String,
    index: usize,
    block: &BasicBlockData,
    section: &TableSection,
) -> Result<(), Unprintable> {
    let cleanup = if block.is_cleanup { " cleanup" } else { "" };
    out.push_str(&format!("  bb{index}{cleanup}: {{\n"));
    for statement in &block.statements {
        out.push_str("    ");
        write_statement_kind(out, &statement.kind, section)?;
        out.push_str(";\n");
    }
    if let Some(terminator) = &block.terminator {
        out.push_str("    ");
        write_terminator_kind(out, &terminator.kind)?;
        out.push('\n');
    }
    out.push_str("  }\n");
    Ok(())
}

/// `bodies` in the text form, one after another.
pub fn print_program(bodies: &[(String, Body)]) -> Result<String, Unprintable> {
    let printed: Result<Vec<String>, Unprintable> = (bodies.iter())
        .map(|(name, body)| print_body(name, body))
        .collect();
    Ok(printed?.join("\n"))
}

/// The bodies `text` spells, one after another, read whole; each answers
/// from `tables` and names runtime entry points `runtime` answers for.
pub fn parse_program(
    text: &str,
    runtime: RuntimeLookup<'_>,
    tables: &ProgramTables,
) -> Result<Vec<(String, Body)>, ParseError> {
    let mut cursor = Cursor::with_runtime(text, runtime)?;
    let mut bodies = Vec::new();
    while !cursor.is_done() {
        bodies.push(read_body(&mut cursor, tables)?);
    }
    Ok(bodies)
}

/// The words a terminator starts with, which no statement does.
const TERMINATOR_WORDS: [&str; 7] = [
    "goto",
    "return",
    "unreachable",
    "switch",
    "call",
    "vcall",
    "launch",
];

/// The body `text` spells and its name, read whole, naming runtime entry
/// points `runtime` answers for and answering its layout questions from
/// `tables`.
pub fn parse_body(
    text: &str,
    runtime: RuntimeLookup<'_>,
    tables: &ProgramTables,
) -> Result<(String, Body), ParseError> {
    let mut cursor = Cursor::with_runtime(text, runtime)?;
    let parsed = read_body(&mut cursor, tables)?;
    if !cursor.is_done() {
        return Err(cursor.error("expected the end of the body"));
    }
    Ok(parsed)
}

pub(super) fn read_body(
    cursor: &mut Cursor,
    tables: &ProgramTables,
) -> Result<(String, Body), ParseError> {
    cursor.require_word("body")?;
    let name = read_quoted(cursor)?;
    let model = read_model(cursor)?;
    cursor.require_word("args")?;
    let arg_count = read_count(cursor, "an argument count")?;
    let mut body = Body::new(arg_count, Span::default(), model);
    body.basic_blocks.clear();
    body.rc_classifier = tables.rc_classifier.clone();
    body.resource_types = Rc::clone(&tables.resource_types);
    if cursor.eat_word("source") {
        body.source = Some(SourceId::new(read_count(cursor, "a source index")?));
    }
    cursor.require("{")?;
    read_headers(cursor, &mut body)?;
    while cursor.eat_word("let") {
        read_local_into(cursor, &mut body)?;
    }
    let mut section = Vec::new();
    while cursor.eat_word("table") {
        read_entry(cursor, &mut section)?;
    }
    while !cursor.eat("}") {
        read_block_into(cursor, &mut body, &section)?;
    }
    Ok((name, body))
}

fn read_model(cursor: &mut Cursor) -> Result<ExecutionModel, ParseError> {
    let found = if let Token::Word(word) = cursor.next()? {
        MODELS.iter().find(|(w, _)| *w == word).map(|(_, m)| *m)
    } else {
        None
    };
    found.ok_or_else(|| cursor.error_back("expected `cpu`, `async`, `gpu_kernel` or `gpu_device`"))
}

fn read_headers(cursor: &mut Cursor, body: &mut Body) -> Result<(), ParseError> {
    loop {
        if cursor.eat_word("signature") {
            body.signature = read_signature(cursor)?;
        } else if cursor.eat_word("generics") {
            body.generics = read_generics(cursor)?;
        } else if cursor.eat_word("captures") {
            body.captures = read_captures(cursor)?;
        } else if cursor.eat_word("gpu") {
            body.backend_metadata = Some(BackendMetadata::Gpu(read_gpu_metadata(cursor)?));
        } else {
            return Ok(());
        }
    }
}

/// The items of a header section, `{ item* }`: each word `read_item` reads
/// the rest of.
fn read_section(
    cursor: &mut Cursor,
    mut read_item: impl FnMut(&mut Cursor, &str) -> Result<bool, ParseError>,
) -> Result<(), ParseError> {
    cursor.require("{")?;
    while !cursor.eat("}") {
        let Token::Word(word) = cursor.next()? else {
            return Err(cursor.error_back("expected a header item"));
        };
        if !read_item(cursor, &word)? {
            return Err(cursor.error_back("this header holds no such item"));
        }
    }
    Ok(())
}

fn read_bools(cursor: &mut Cursor) -> Result<Vec<bool>, ParseError> {
    cursor.require("[")?;
    let mut values = Vec::new();
    while !cursor.eat("]") {
        values.push(match cursor.next()? {
            Token::Integer(0) => false,
            Token::Integer(1) => true,
            Token::Integer(_)
            | Token::Big(_)
            | Token::Word(_)
            | Token::Quoted(_)
            | Token::Punct(_) => return Err(cursor.error_back("expected `0` or `1`")),
        });
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(values)
}

fn read_signature(cursor: &mut Cursor) -> Result<Signature, ParseError> {
    let mut signature = Signature::default();
    read_section(cursor, |cursor, word| {
        match word {
            "out" => signature.out_params = read_bools(cursor)?,
            "storage_read_write" => signature.storage_read_write = read_bools(cursor)?,
            "kept" => signature.kept_params = read_bools(cursor)?,
            "written" => signature.param_written = read_bools(cursor)?,
            "receiver" => signature.receiver = Some(read_local(cursor)?),
            "allocator" => signature.allocator = Some(read_local(cursor)?),
            "lends_result" => signature.lends_result = true,
            "lends_through" => {
                let param = read_local(cursor)?;
                let lent = read_positions(cursor)?;
                signature.lent_value_params.insert(param, lent);
            }
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(signature)
}

fn read_names(cursor: &mut Cursor) -> Result<HashSet<String>, ParseError> {
    cursor.require("[")?;
    let mut names = HashSet::new();
    while !cursor.eat("]") {
        names.insert(read_quoted(cursor)?);
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(names)
}

fn read_generics(cursor: &mut Cursor) -> Result<Generics, ParseError> {
    let mut generics = Generics::default();
    read_section(cursor, |cursor, word| {
        match word {
            "instance" => generics.instance = Some(read_type(cursor)?),
            "type_params" => generics.type_params = read_names(cursor)?,
            "open" => generics.open_params = read_names(cursor)?,
            "bound" => generics.bound_params = read_names(cursor)?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(generics)
}

fn read_positions(cursor: &mut Cursor) -> Result<BTreeSet<usize>, ParseError> {
    cursor.require("[")?;
    let mut positions = BTreeSet::new();
    while !cursor.eat("]") {
        positions.insert(read_count(cursor, "an argument position")?);
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(positions)
}

fn read_locals(cursor: &mut Cursor) -> Result<Vec<Local>, ParseError> {
    cursor.require("[")?;
    let mut locals = Vec::new();
    while !cursor.eat("]") {
        locals.push(read_local(cursor)?);
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(locals)
}

fn read_captures(cursor: &mut Cursor) -> Result<Captures, ParseError> {
    let mut captures = Captures::default();
    read_section(cursor, |cursor, word| {
        match word {
            "closure" => {
                cursor.require("(")?;
                captures.closure = Some(crate::mir::symbol::text::read_symbol(cursor)?);
                cursor.require(")")?;
            }
            "env" => captures.env_capture_locals = read_locals(cursor)?,
            "lent" => captures.lent = read_locals(cursor)?.into_iter().collect(),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(captures)
}

fn read_sizes(cursor: &mut Cursor) -> Result<[u32; 3], ParseError> {
    cursor.require("[")?;
    let mut sizes = [0u32; 3];
    for (position, size) in sizes.iter_mut().enumerate() {
        if position > 0 {
            cursor.require(",")?;
        }
        let n = read_count(cursor, "a size")?;
        *size = u32::try_from(n).map_err(|_| cursor.error_back("expected a 32-bit size"))?;
    }
    cursor.require("]")?;
    Ok(sizes)
}

fn read_gpu_metadata(cursor: &mut Cursor) -> Result<GpuBodyMetadata, ParseError> {
    let mut gpu = GpuBodyMetadata::default();
    read_section(cursor, |cursor, word| {
        match word {
            "workgroup" => gpu.workgroup_size = Some(read_sizes(cursor)?),
            "grid" => gpu.grid_size = Some(read_sizes(cursor)?),
            "extent" => gpu.logical_extent = Some(read_sizes(cursor)?),
            "frame_step" => gpu.is_frame_step = true,
            "needs" => gpu.required_capabilities = read_capabilities(cursor)?,
            "keys" => gpu.frame_keyboard = Some(read_frame_keyboard(cursor)?),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    Ok(gpu)
}

/// The keys a frame pass asks about: its word count, then each key's bit and
/// name.
fn read_frame_keyboard(cursor: &mut Cursor) -> Result<FrameKeyboard, ParseError> {
    let words = read_count(cursor, "a key word count")?;
    let words = u32::try_from(words).map_err(|_| cursor.error_back("expected a 32-bit count"))?;
    cursor.require("[")?;
    let mut keys = Vec::new();
    while !cursor.eat("]") {
        let bit = read_count(cursor, "a key bit")?;
        let bit = u32::try_from(bit).map_err(|_| cursor.error_back("expected a 32-bit bit"))?;
        keys.push(FrameKey {
            bit,
            name: read_quoted(cursor)?,
        });
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(FrameKeyboard { words, keys })
}

fn read_capabilities(cursor: &mut Cursor) -> Result<Vec<GpuCapability>, ParseError> {
    cursor.require("[")?;
    let mut capabilities = Vec::new();
    while !cursor.eat("]") {
        let found = if let Token::Word(word) = cursor.next()? {
            CAPABILITIES
                .iter()
                .find(|(w, _)| *w == word)
                .map(|(_, c)| *c)
        } else {
            None
        };
        capabilities.push(found.ok_or_else(|| cursor.error_back("expected a device capability"))?);
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(capabilities)
}

fn read_local_into(cursor: &mut Cursor, body: &mut Body) -> Result<(), ParseError> {
    let local = read_local(cursor)?;
    if local.0 != body.local_decls.len() {
        return Err(cursor.error_back(&format!(
            "expected the next local, `_{}`",
            body.local_decls.len()
        )));
    }
    cursor.require(":")?;
    let mut decl = LocalDecl::new(read_type(cursor)?, Span::default());
    loop {
        if cursor.eat_word("name") {
            decl.name = Some(read_quoted(cursor)?.into());
        } else if cursor.eat_word("user") {
            decl.is_user_variable = true;
        } else if cursor.eat_word("gpu") {
            decl.residency = BindingResidency::Gpu;
        } else if cursor.eat_word("storage") {
            decl.storage_class = read_storage_class(cursor)?;
        } else if cursor.eat_word("handle") {
            decl.device_handle =
                Some(DeviceHandleId(read_count(cursor, "a device handle")? as u64));
        } else if cursor.eat_word("borrowed_handle") {
            decl.device_handle_borrowed = true;
        } else if cursor.eat_word("uniform") {
            decl.launch_uniform = Some(read_uniform(cursor)?);
        } else if cursor.eat_word("flag") {
            decl.flag_of = Some(read_flag_of(cursor)?);
        } else if cursor.eat_word("holds") {
            decl.holds_for = Some(read_local(cursor)?);
        } else if cursor.eat_word("walking_index") {
            decl.is_walking_index = true;
        } else if cursor.eat_word("thread_index_widening") {
            decl.is_thread_index_widening = true;
        } else {
            break;
        }
    }
    body.local_decls.push(decl);
    Ok(())
}

fn read_storage_class(cursor: &mut Cursor) -> Result<StorageClass, ParseError> {
    for (word, class) in STORAGE {
        if cursor.eat_word(word) {
            return Ok(class);
        }
    }
    Err(cursor.error("expected a storage class: `shared`, `global`, `constant`, `private`, `uniform` or `storage`"))
}

fn read_uniform(cursor: &mut Cursor) -> Result<LaunchUniform, ParseError> {
    if cursor.eat_word("loop_bound") {
        return Ok(LaunchUniform::LoopBound);
    }
    cursor.require_word("range_start")?;
    Ok(LaunchUniform::RangeStart)
}

fn read_flag_of(cursor: &mut Cursor) -> Result<FlagOf, ParseError> {
    if cursor.eat_word("stale") {
        let handle = read_count(cursor, "a device handle")?;
        return Ok(FlagOf::Stale(DeviceHandleId(handle as u64)));
    }
    cursor.require_word("drop")?;
    Ok(FlagOf::Drop(read_local(cursor)?))
}

fn read_block_into(
    cursor: &mut Cursor,
    body: &mut Body,
    section: &[Rc<ConstantTable>],
) -> Result<(), ParseError> {
    let block = read_block(cursor)?;
    if block.0 != body.basic_blocks.len() {
        return Err(cursor.error_back(&format!(
            "expected the next block, `bb{}`",
            body.basic_blocks.len()
        )));
    }
    let mut data = BasicBlockData::new(None);
    data.is_cleanup = cursor.eat_word("cleanup");
    cursor.require(":")?;
    cursor.require("{")?;
    while !cursor.eat("}") {
        let starts_terminator =
            matches!(cursor.peek(), Some(Token::Word(w)) if TERMINATOR_WORDS.contains(&w.as_str()));
        if starts_terminator {
            let kind = read_terminator(cursor)?;
            data.terminator = Some(crate::mir::Terminator::new(kind, Span::default()));
            cursor.require("}")?;
            break;
        }
        let kind = read_statement(cursor, section)?;
        data.statements.push(crate::mir::Statement {
            kind,
            span: Span::default(),
        });
        cursor.require(";")?;
    }
    body.basic_blocks.push(data);
    Ok(())
}

/// `body` with every span in it empty and its rewrite count at zero, as a
/// parsed body holds them; each table it reads is cleared once.
pub fn body_without_spans(body: &Body) -> Body {
    let mut clean = body.clone();
    clean.span = Span::default();
    clean.reset_generation();
    for decl in &mut clean.local_decls {
        decl.span = Span::default();
        decl.name_span = Span::default();
        decl.ty = without_spans(&decl.ty);
    }
    let mut tables = SpanFreeTables::default();
    for block in &mut clean.basic_blocks {
        for statement in &mut block.statements {
            *statement = cleared_statement(statement, &mut tables);
        }
        if let Some(terminator) = &mut block.terminator {
            *terminator = terminator_without_spans(terminator);
        }
    }
    clean.generics.instance = clean.generics.instance.as_ref().map(without_spans);
    clean
}
