// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a symbol, for [`crate::mir::text`].
//!
//! A symbol is written by its parts, never by the link name codegen gives
//! it, so the parser builds it back from the parts and no link name is ever
//! read apart. A type argument is written as the token the symbol already
//! holds for it, quoted.
//!
//! ```text
//! symbol  := kind ['on' '[' position ':' handle, … ']']
//! kind    := fn module name tokens ['nested' id] | method name tokens '.' name tokens
//!          | vtable name tokens | closure closure_kind id tokens
//!          | kernel (forall | reduce | pass n) index | runtime "name" | entry
//!          | thunk (drop | decref | clone | compare | equals | hash) subject
//!          | trampoline '(' (word | address), … ')' ['->' word]
//!          | datum name (wgsl | name) | string index (bytes | object)
//!          | adapter '(' symbol ')' '[' (owned | lent), … ']'
//! module  := program | imported '[' name, … ']'
//! tokens  := '<' "token", … '>'
//! closure_kind := lambda | fnref name | nested name | slot n
//! subject := named name tokens | structural "encoding" | env '(' symbol ')'
//! word    := i8 | i16 | i32 | i64 | i128 | f32 | f64 | ptr
//! ```
//!
//! A runtime entry point is written by its name alone; what it does to its
//! arguments is its declaration's, so the parser asks the caller for it.

use std::borrow::Cow;

use super::trampoline::{TrampolineArgument, TrampolineShape, TrampolineWord};
use super::{
    ClosureKind, ConstantTablePart, GpuKernelKind, KernelDatum, StringLiteralPart, Symbol,
    SymbolKind, ThunkKind, ThunkSubject, Token,
};
use crate::mir::body::DeviceHandleId;
use crate::mir::text::lexer::{Cursor, Token as Lexeme};
use crate::mir::text::ParseError;
use crate::type_checker::ModuleId;

/// The trampoline words, by the word that spells each.
const WORDS: [(&str, TrampolineWord); 8] = [
    ("i8", TrampolineWord::I8),
    ("i16", TrampolineWord::I16),
    ("i32", TrampolineWord::I32),
    ("i64", TrampolineWord::I64),
    ("i128", TrampolineWord::I128),
    ("f32", TrampolineWord::F32),
    ("f64", TrampolineWord::F64),
    ("ptr", TrampolineWord::Pointer),
];

/// The thunk kinds, by the word that spells each.
const THUNKS: [(&str, ThunkKind); 6] = [
    ("drop", ThunkKind::Drop),
    ("decref", ThunkKind::Decref),
    ("clone", ThunkKind::Clone),
    ("compare", ThunkKind::Compare),
    ("equals", ThunkKind::Equals),
    ("hash", ThunkKind::Hash),
];

/// `symbol` in the text form.
pub(crate) fn write_symbol(out: &mut String, symbol: &Symbol) {
    write_kind(out, &symbol.kind);
    if symbol.residency.is_empty() {
        return;
    }
    let handles: Vec<String> = (symbol.residency.iter())
        .map(|(position, handle)| format!("{position}: {}", handle.0))
        .collect();
    out.push_str(&format!(" on [{}]", handles.join(", ")));
}

fn write_kind(out: &mut String, kind: &SymbolKind) {
    match kind {
        SymbolKind::Function {
            module,
            name,
            args,
            nested,
        } => {
            out.push_str("fn ");
            write_module(out, module);
            out.push(' ');
            write_name(out, name);
            write_tokens(out, args);
            if let Some(statement) = nested {
                out.push_str(&format!(" nested {statement}"));
            }
        }
        SymbolKind::Method {
            owner,
            owner_args,
            method,
            method_args,
        } => {
            out.push_str("method ");
            write_name(out, owner);
            write_tokens(out, owner_args);
            out.push_str(" . ");
            write_name(out, method);
            write_tokens(out, method_args);
        }
        SymbolKind::Vtable { class, args } => {
            out.push_str("vtable ");
            write_name(out, class);
            write_tokens(out, args);
        }
        SymbolKind::Closure {
            kind,
            id,
            context_args,
        } => {
            out.push_str("closure ");
            write_closure_kind(out, kind);
            out.push_str(&format!(" {id}"));
            write_tokens(out, context_args);
        }
        SymbolKind::GpuKernel { kind, index } => {
            let kind = match kind {
                GpuKernelKind::Forall => "forall".to_string(),
                GpuKernelKind::Reduce => "reduce".to_string(),
                GpuKernelKind::FramePass { pass } => format!("pass {pass}"),
            };
            out.push_str(&format!("kernel {kind} {index}"));
        }
        SymbolKind::Runtime(callee) => {
            out.push_str("runtime ");
            write_name(out, callee.name());
        }
        SymbolKind::Entry => out.push_str("entry"),
        SymbolKind::TypeThunk { kind, subject } => write_thunk(out, *kind, subject),
        SymbolKind::ClosureTrampoline(shape) => write_trampoline(out, shape),
        SymbolKind::KernelDatum { kernel, datum } => {
            out.push_str("datum ");
            write_name(out, kernel);
            out.push_str(match datum {
                KernelDatum::Wgsl => " wgsl",
                KernelDatum::Name => " name",
            });
        }
        SymbolKind::StringLiteral { index, part } => write_string_literal(out, *index, *part),
        SymbolKind::ConstantTable { index, part } => write_constant_table(out, *index, *part),
        SymbolKind::SlotAdapter { target, owned } => {
            out.push_str("adapter (");
            write_symbol(out, target);
            let owned: Vec<&str> = (owned.iter())
                .map(|is_owned| if *is_owned { "owned" } else { "lent" })
                .collect();
            out.push_str(&format!(") [{}]", owned.join(", ")));
        }
    }
}

fn write_module(out: &mut String, module: &ModuleId) {
    match module {
        ModuleId::Program => out.push_str("program"),
        ModuleId::Imported(path) => {
            out.push_str("imported [");
            for (position, part) in path.iter().enumerate() {
                if position > 0 {
                    out.push_str(", ");
                }
                write_name(out, part);
            }
            out.push(']');
        }
    }
}

fn write_tokens(out: &mut String, tokens: &[Token]) {
    out.push('<');
    for (position, token) in tokens.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        out.push_str(&quoted(token));
    }
    out.push('>');
}

fn write_closure_kind(out: &mut String, kind: &ClosureKind) {
    match kind {
        ClosureKind::Lambda => out.push_str("lambda"),
        ClosureKind::FunctionReference(link) => {
            out.push_str("fnref ");
            out.push_str(&quoted(link));
        }
        ClosureKind::NestedFunction(name) => {
            out.push_str("nested ");
            out.push_str(&quoted(name));
        }
        ClosureKind::SlotAdapter { position } => out.push_str(&format!("slot {position}")),
    }
}

fn write_string_literal(out: &mut String, index: usize, part: StringLiteralPart) {
    let part = match part {
        StringLiteralPart::Bytes => "bytes",
        StringLiteralPart::Object => "object",
    };
    out.push_str(&format!("string {index} {part}"));
}

fn write_constant_table(out: &mut String, index: usize, part: ConstantTablePart) {
    let part = match part {
        ConstantTablePart::Header => "header",
        ConstantTablePart::Elements => "elements",
    };
    out.push_str(&format!("table {index} {part}"));
}

fn write_thunk(out: &mut String, kind: ThunkKind, subject: &ThunkSubject) {
    let word = THUNKS
        .iter()
        .find(|(_, k)| *k == kind)
        .map_or("drop", |(w, _)| w);
    out.push_str(&format!("thunk {word} "));
    match subject {
        ThunkSubject::Named { name, args } => {
            out.push_str("named ");
            write_name(out, name);
            write_tokens(out, args);
        }
        ThunkSubject::Structural(encoding) => {
            out.push_str("structural ");
            out.push_str(&quoted(encoding));
        }
        ThunkSubject::Environment(symbol) => {
            out.push_str("env (");
            write_symbol(out, symbol);
            out.push(')');
        }
    }
}

fn write_trampoline(out: &mut String, shape: &TrampolineShape) {
    let word = |w: TrampolineWord| {
        WORDS
            .iter()
            .find(|(_, x)| *x == w)
            .map_or("ptr", |(s, _)| s)
    };
    let arguments: Vec<&str> = (shape.arguments.iter())
        .map(|argument| match argument {
            TrampolineArgument::Word(w) => word(*w),
            TrampolineArgument::Address => "address",
        })
        .collect();
    out.push_str(&format!("trampoline ({})", arguments.join(", ")));
    if let Some(result) = shape.result {
        out.push_str(&format!(" -> {}", word(result)));
    }
}

/// `name` quoted, always: a symbol's names may hold any character.
fn write_name(out: &mut String, name: &str) {
    out.push_str(&quoted(name));
}

fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The symbol at the cursor; the cursor answers the record of a runtime
/// entry point named by its C name.
pub(crate) fn read_symbol(cursor: &mut Cursor) -> Result<Symbol, ParseError> {
    let kind = read_kind(cursor)?;
    let mut residency = Vec::new();
    if cursor.eat_word("on") {
        cursor.require("[")?;
        while !cursor.eat("]") {
            let position = read_count(cursor)?;
            cursor.require(":")?;
            let handle = read_count(cursor)?;
            residency.push((position, DeviceHandleId(handle as u64)));
            if !cursor.eat(",") {
                cursor.require("]")?;
                break;
            }
        }
    }
    Ok(Symbol { kind, residency })
}

fn read_kind(cursor: &mut Cursor) -> Result<SymbolKind, ParseError> {
    let word = read_word(cursor, "a symbol kind")?;
    Ok(match word.as_str() {
        "fn" => SymbolKind::Function {
            module: read_module(cursor)?,
            name: read_name(cursor)?,
            args: read_tokens(cursor)?,
            nested: read_declaring_statement(cursor)?,
        },
        "method" => {
            let owner = read_name(cursor)?;
            let owner_args = read_tokens(cursor)?;
            cursor.require(".")?;
            SymbolKind::Method {
                owner,
                owner_args,
                method: read_name(cursor)?,
                method_args: read_tokens(cursor)?,
            }
        }
        "vtable" => SymbolKind::Vtable {
            class: read_name(cursor)?,
            args: read_tokens(cursor)?,
        },
        "closure" => SymbolKind::Closure {
            kind: read_closure_kind(cursor)?,
            id: read_count(cursor)?,
            context_args: read_tokens(cursor)?,
        },
        "kernel" => read_kernel(cursor)?,
        "runtime" => {
            let name = read_name(cursor)?;
            let callee = (cursor.runtime_callee(&name)).ok_or_else(|| {
                cursor.error_back(&format!("no runtime entry point is named `{name}`"))
            })?;
            SymbolKind::Runtime(callee)
        }
        "entry" => SymbolKind::Entry,
        "thunk" => read_thunk(cursor)?,
        "trampoline" => SymbolKind::ClosureTrampoline(read_trampoline(cursor)?),
        "datum" => {
            let kernel = read_name(cursor)?;
            let datum = match read_word(cursor, "`wgsl` or `name`")?.as_str() {
                "wgsl" => KernelDatum::Wgsl,
                "name" => KernelDatum::Name,
                _ => return Err(cursor.error_back("expected `wgsl` or `name`")),
            };
            SymbolKind::KernelDatum { kernel, datum }
        }
        "string" => {
            let index = read_count(cursor)?;
            let part = match read_word(cursor, "`bytes` or `object`")?.as_str() {
                "bytes" => StringLiteralPart::Bytes,
                "object" => StringLiteralPart::Object,
                _ => return Err(cursor.error_back("expected `bytes` or `object`")),
            };
            SymbolKind::StringLiteral { index, part }
        }
        "table" => SymbolKind::ConstantTable {
            index: read_count(cursor)?,
            part: read_constant_table_part(cursor)?,
        },
        "adapter" => read_adapter(cursor)?,
        _ => return Err(cursor.error_back("expected a symbol kind")),
    })
}

/// The statement a function a body declares is declared by, written after
/// the function's type arguments; `None` for a top-level function.
fn read_declaring_statement(cursor: &mut Cursor) -> Result<Option<usize>, ParseError> {
    if !cursor.eat_word("nested") {
        return Ok(None);
    }
    read_count(cursor).map(Some)
}

fn read_constant_table_part(cursor: &mut Cursor) -> Result<ConstantTablePart, ParseError> {
    let word = read_word(cursor, "`header` or `elements`")?;
    if word == "header" {
        Ok(ConstantTablePart::Header)
    } else if word == "elements" {
        Ok(ConstantTablePart::Elements)
    } else {
        Err(cursor.error_back("expected `header` or `elements`"))
    }
}

fn read_module(cursor: &mut Cursor) -> Result<ModuleId, ParseError> {
    match read_word(cursor, "`program` or `imported`")?.as_str() {
        "program" => Ok(ModuleId::Program),
        "imported" => {
            cursor.require("[")?;
            let mut path = Vec::new();
            while !cursor.eat("]") {
                path.push(read_name(cursor)?);
                if !cursor.eat(",") {
                    cursor.require("]")?;
                    break;
                }
            }
            Ok(ModuleId::Imported(path))
        }
        _ => Err(cursor.error_back("expected `program` or `imported`")),
    }
}

fn read_tokens(cursor: &mut Cursor) -> Result<Vec<Token>, ParseError> {
    cursor.require("<")?;
    let mut tokens = Vec::new();
    while !cursor.eat(">") {
        tokens.push(Cow::Owned(read_name(cursor)?));
        if !cursor.eat(",") {
            cursor.require(">")?;
            break;
        }
    }
    Ok(tokens)
}

fn read_closure_kind(cursor: &mut Cursor) -> Result<ClosureKind, ParseError> {
    Ok(match read_word(cursor, "a closure kind")?.as_str() {
        "lambda" => ClosureKind::Lambda,
        "fnref" => ClosureKind::FunctionReference(read_name(cursor)?),
        "nested" => ClosureKind::NestedFunction(read_name(cursor)?),
        "slot" => ClosureKind::SlotAdapter {
            position: read_count(cursor)?,
        },
        _ => return Err(cursor.error_back("expected `lambda`, `fnref`, `nested` or `slot`")),
    })
}

fn read_kernel(cursor: &mut Cursor) -> Result<SymbolKind, ParseError> {
    let kind = match read_word(cursor, "a kernel kind")?.as_str() {
        "forall" => GpuKernelKind::Forall,
        "reduce" => GpuKernelKind::Reduce,
        "pass" => GpuKernelKind::FramePass {
            pass: read_count(cursor)?,
        },
        _ => return Err(cursor.error_back("expected `forall`, `reduce` or `pass`")),
    };
    Ok(SymbolKind::GpuKernel {
        kind,
        index: read_count(cursor)?,
    })
}

fn read_thunk(cursor: &mut Cursor) -> Result<SymbolKind, ParseError> {
    let word = read_word(cursor, "a thunk kind")?;
    let Some((_, kind)) = THUNKS.iter().find(|(w, _)| *w == word) else {
        return Err(cursor.error_back("expected a thunk kind"));
    };
    let subject = match read_word(cursor, "a thunk subject")?.as_str() {
        "named" => ThunkSubject::Named {
            name: read_name(cursor)?,
            args: read_tokens(cursor)?,
        },
        "structural" => ThunkSubject::Structural(read_name(cursor)?),
        "env" => {
            cursor.require("(")?;
            let symbol = read_symbol(cursor)?;
            cursor.require(")")?;
            ThunkSubject::Environment(Box::new(symbol))
        }
        _ => return Err(cursor.error_back("expected `named`, `structural` or `env`")),
    };
    Ok(SymbolKind::TypeThunk {
        kind: *kind,
        subject,
    })
}

fn read_trampoline(cursor: &mut Cursor) -> Result<TrampolineShape, ParseError> {
    cursor.require("(")?;
    let mut arguments = Vec::new();
    while !cursor.eat(")") {
        let word = read_word(cursor, "a trampoline word or `address`")?;
        let argument = match word.as_str() {
            "address" => TrampolineArgument::Address,
            other => TrampolineArgument::Word(trampoline_word(cursor, other)?),
        };
        arguments.push(argument);
        if !cursor.eat(",") {
            cursor.require(")")?;
            break;
        }
    }
    let result = if cursor.eat("->") {
        let word = read_word(cursor, "a trampoline word")?;
        Some(trampoline_word(cursor, &word)?)
    } else {
        None
    };
    Ok(TrampolineShape { arguments, result })
}

fn trampoline_word(cursor: &Cursor, word: &str) -> Result<TrampolineWord, ParseError> {
    (WORDS.iter())
        .find(|(spelled, _)| *spelled == word)
        .map(|(_, w)| *w)
        .ok_or_else(|| cursor.error_back("expected a trampoline word"))
}

fn read_adapter(cursor: &mut Cursor) -> Result<SymbolKind, ParseError> {
    cursor.require("(")?;
    let target = Box::new(read_symbol(cursor)?);
    cursor.require(")")?;
    cursor.require("[")?;
    let mut owned = Vec::new();
    while !cursor.eat("]") {
        owned.push(match read_word(cursor, "`owned` or `lent`")?.as_str() {
            "owned" => true,
            "lent" => false,
            _ => return Err(cursor.error_back("expected `owned` or `lent`")),
        });
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    Ok(SymbolKind::SlotAdapter { target, owned })
}

fn read_word(cursor: &mut Cursor, what: &str) -> Result<String, ParseError> {
    let Lexeme::Word(word) = cursor.next()? else {
        return Err(cursor.error_back(&format!("expected {what}")));
    };
    Ok(word)
}

fn read_name(cursor: &mut Cursor) -> Result<String, ParseError> {
    let Lexeme::Quoted(name) = cursor.next()? else {
        return Err(cursor.error_back("expected a quoted name"));
    };
    Ok(name)
}

fn read_count(cursor: &mut Cursor) -> Result<usize, ParseError> {
    let Lexeme::Integer(n) = cursor.next()? else {
        return Err(cursor.error_back("expected a count"));
    };
    usize::try_from(n).map_err(|_| cursor.error_back("expected a count"))
}
