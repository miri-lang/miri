// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a terminator.
//!
//! ```text
//! terminator := goto block | return | unreachable
//!             | switch operand to '[' value ':' block, … ']' otherwise block
//!             | call place '=' operand '(' operands ')' call_facts target
//!             | vcall place '=' slot n '(' operands ')' [modes] [params] target
//!             | launch place '=' operand grid operand block operand
//!                 captures '[' capture, … ']' scalars '(' operands ')'
//!                 [bound_x operand] … [start_z operand] [literal_grid '[' n, n, n ']'] target
//! call_facts := [modes '[' mode, … ']'] [handles '[' handle, … ']'] [flags '[' flag, … ']']
//!               [overwrites '[' field, … ']']
//!               [closures_overwrite '[' field, … ']']
//! capture    := operand [read_only] [narrow] [handle n]
//! mode       := borrowed | out | owned | donated
//! handle     := '-' | n
//! flag       := quiet | unique_receiver | lends_result | unshares | frame_step
//! field      := '-' | n                 a lone `-`: the callee overwrites none
//! target     := ['->' block]       none: the call does not return
//! ```
//!
//! A list a body holds empty (every argument passed `Borrowed`, no device
//! handle) is written by leaving its section out, so an empty list and a
//! list of defaults read back apart.

use crate::error::syntax::Span;
use crate::mir::block::BasicBlock;
use crate::mir::body::DeviceHandleId;
use crate::mir::terminator::{CallFlags, Discriminant, FieldSet, GpuLaunchArgs};
use crate::mir::{ArgMode, Operand, Place, Terminator, TerminatorKind};

use super::lexer::{Cursor, RuntimeLookup, Token};
use super::places::{
    operand_without_spans, read_count, read_operand, read_place, write_operand, write_place,
};
use super::statements::read_block;
use super::types::{read_type, without_spans, write_type, Unprintable};
use super::ParseError;

/// The argument modes, by the word that spells each.
const MODES: [(&str, ArgMode); 4] = [
    ("borrowed", ArgMode::Borrowed),
    ("out", ArgMode::Out),
    ("owned", ArgMode::Owned),
    ("donated", ArgMode::Donated),
];

/// The optional launch operands, by the word that introduces each.
const LAUNCH_BOUNDS: [&str; 6] = [
    "bound_x", "bound_y", "bound_z", "start_x", "start_y", "start_z",
];

/// `terminator` in the text form.
pub fn print_terminator(terminator: &Terminator) -> Result<String, Unprintable> {
    let mut out = String::new();
    write_terminator_kind(&mut out, &terminator.kind)?;
    Ok(out)
}

/// The terminator `text` spells, read whole, naming runtime entry points
/// `runtime` answers for.
pub fn parse_terminator(text: &str, runtime: RuntimeLookup<'_>) -> Result<Terminator, ParseError> {
    let mut cursor = Cursor::with_runtime(text, runtime)?;
    let kind = read_terminator(&mut cursor)?;
    if !cursor.is_done() {
        return Err(cursor.error("expected the end of the terminator"));
    }
    Ok(Terminator::new(kind, Span::default()))
}

pub(super) fn write_terminator_kind(
    out: &mut String,
    kind: &TerminatorKind,
) -> Result<(), Unprintable> {
    match kind {
        TerminatorKind::Goto { target } => out.push_str(&format!("goto bb{}", target.0)),
        TerminatorKind::Return => out.push_str("return"),
        TerminatorKind::Unreachable => out.push_str("unreachable"),
        TerminatorKind::SwitchInt {
            discr,
            targets,
            otherwise,
        } => {
            out.push_str("switch ");
            write_operand(out, discr)?;
            let arms: Vec<String> = (targets.iter())
                .map(|(value, block)| format!("{}: bb{}", value.0, block.0))
                .collect();
            out.push_str(&format!(
                " to [{}] otherwise bb{}",
                arms.join(", "),
                otherwise.0
            ));
        }
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            arg_handles,
            flags,
            destination,
            target,
        } => {
            out.push_str("call ");
            write_place(out, destination);
            out.push_str(" = ");
            write_operand(out, func)?;
            write_operands(out, args)?;
            write_modes(out, arg_modes);
            write_handles(out, arg_handles);
            write_flags(out, flags);
            write_target(out, *target);
        }
        TerminatorKind::VirtualCall {
            vtable_slot,
            args,
            arg_modes,
            param_types,
            destination,
            target,
        } => {
            out.push_str("vcall ");
            write_place(out, destination);
            out.push_str(&format!(" = slot {vtable_slot}"));
            write_operands(out, args)?;
            write_modes(out, arg_modes);
            write_param_types(out, param_types)?;
            write_target(out, *target);
        }
        TerminatorKind::GpuLaunch { .. } => write_launch(out, kind)?,
    }
    Ok(())
}

fn write_operands(out: &mut String, operands: &[Operand]) -> Result<(), Unprintable> {
    out.push('(');
    for (position, operand) in operands.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        write_operand(out, operand)?;
    }
    out.push(')');
    Ok(())
}

fn write_modes(out: &mut String, modes: &[ArgMode]) {
    if modes.is_empty() {
        return;
    }
    let words: Vec<&str> = (modes.iter())
        .map(|mode| {
            MODES
                .iter()
                .find(|(_, m)| m == mode)
                .map_or("borrowed", |(w, _)| w)
        })
        .collect();
    out.push_str(&format!(" modes [{}]", words.join(", ")));
}

fn write_handles(out: &mut String, handles: &[Option<DeviceHandleId>]) {
    if handles.is_empty() {
        return;
    }
    let words: Vec<String> = (handles.iter())
        .map(|handle| handle.map_or_else(|| "-".to_string(), |h| h.0.to_string()))
        .collect();
    out.push_str(&format!(" handles [{}]", words.join(", ")));
}

fn write_flags(out: &mut String, flags: &CallFlags) {
    let named = [
        (flags.quiet, "quiet"),
        (flags.unique_receiver, "unique_receiver"),
        (flags.lends_result, "lends_result"),
        (flags.unshares, "unshares"),
        (flags.frame_step, "frame_step"),
    ];
    let set: Vec<&str> = named
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, w)| *w)
        .collect();
    if !set.is_empty() {
        out.push_str(&format!(" flags [{}]", set.join(", ")));
    }
    let overwritten = [
        (flags.overwrites, "overwrites"),
        (flags.closures_overwrite, "closures_overwrite"),
    ];
    for (fields, word) in overwritten {
        let Some(fields) = fields else {
            continue;
        };
        let listed: Vec<String> = fields.iter().map(|field| field.to_string()).collect();
        let listed = if listed.is_empty() {
            "-".to_string()
        } else {
            listed.join(", ")
        };
        out.push_str(&format!(" {word} [{listed}]"));
    }
}

fn write_param_types(
    out: &mut String,
    types: &[Option<crate::ast::types::Type>],
) -> Result<(), Unprintable> {
    if types.is_empty() {
        return Ok(());
    }
    out.push_str(" params [");
    for (position, ty) in types.iter().enumerate() {
        if position > 0 {
            out.push_str(", ");
        }
        match ty {
            Some(ty) => write_type(out, ty)?,
            None => out.push('-'),
        }
    }
    out.push(']');
    Ok(())
}

fn write_target(out: &mut String, target: Option<BasicBlock>) {
    if let Some(target) = target {
        out.push_str(&format!(" -> bb{}", target.0));
    }
}

fn write_launch(out: &mut String, kind: &TerminatorKind) -> Result<(), Unprintable> {
    let TerminatorKind::GpuLaunch {
        kernel,
        grid,
        block,
        launch_args,
        scalar_args,
        uniform_bound_x,
        uniform_bound_y,
        uniform_bound_z,
        uniform_start_x,
        uniform_start_y,
        uniform_start_z,
        literal_grid,
        destination,
        target,
    } = kind
    else {
        return Ok(());
    };
    out.push_str("launch ");
    write_place(out, destination);
    out.push_str(" = ");
    write_operand(out, kernel)?;
    out.push_str(" grid ");
    write_operand(out, grid)?;
    out.push_str(" block ");
    write_operand(out, block)?;
    write_captures(out, launch_args)?;
    out.push_str(" scalars");
    write_operands(out, scalar_args)?;
    let bounds = [
        uniform_bound_x,
        uniform_bound_y,
        uniform_bound_z,
        uniform_start_x,
        uniform_start_y,
        uniform_start_z,
    ];
    for (word, bound) in LAUNCH_BOUNDS.iter().zip(bounds) {
        if let Some(bound) = bound {
            out.push_str(&format!(" {word} "));
            write_operand(out, bound)?;
        }
    }
    if let Some([x, y, z]) = literal_grid {
        out.push_str(&format!(" literal_grid [{x}, {y}, {z}]"));
    }
    write_target(out, *target);
    Ok(())
}

fn write_captures(out: &mut String, captures: &GpuLaunchArgs) -> Result<(), Unprintable> {
    out.push_str(" captures [");
    for position in 0..captures.len() {
        if position > 0 {
            out.push_str(", ");
        }
        write_operand(out, &captures.args()[position])?;
        if captures.arg_read_only().get(position) == Some(&true) {
            out.push_str(" read_only");
        }
        if captures.arg_int_narrow().get(position) == Some(&true) {
            out.push_str(" narrow");
        }
        if let Some(Some(handle)) = captures.arg_handles().get(position) {
            out.push_str(&format!(" handle {}", handle.0));
        }
    }
    out.push(']');
    Ok(())
}

pub(super) fn read_terminator(cursor: &mut Cursor) -> Result<TerminatorKind, ParseError> {
    let word = match cursor.next()? {
        Token::Word(word) => word,
        _ => return Err(cursor.error_back("expected a terminator")),
    };
    Ok(match word.as_str() {
        "goto" => TerminatorKind::Goto {
            target: read_block(cursor)?,
        },
        "return" => TerminatorKind::Return,
        "unreachable" => TerminatorKind::Unreachable,
        "switch" => read_switch(cursor)?,
        "call" => read_call(cursor)?,
        "vcall" => read_virtual_call(cursor)?,
        "launch" => read_launch(cursor)?,
        _ => return Err(cursor.error_back("expected a terminator: `goto`, `return`, `unreachable`, `switch`, `call`, `vcall` or `launch`")),
    })
}

fn read_switch(cursor: &mut Cursor) -> Result<TerminatorKind, ParseError> {
    let discr = read_operand(cursor)?;
    cursor.require_word("to")?;
    cursor.require("[")?;
    let mut targets = Vec::new();
    while !cursor.eat("]") {
        let value = match cursor.next()? {
            Token::Integer(n) => {
                u128::try_from(n).map_err(|_| cursor.error_back("expected a nonnegative value"))?
            }
            _ => return Err(cursor.error_back("expected a value")),
        };
        cursor.require(":")?;
        targets.push((Discriminant(value), read_block(cursor)?));
        if !cursor.eat(",") {
            cursor.require("]")?;
            break;
        }
    }
    cursor.require_word("otherwise")?;
    Ok(TerminatorKind::SwitchInt {
        discr,
        targets,
        otherwise: read_block(cursor)?,
    })
}

/// `place =`.
fn read_destination(cursor: &mut Cursor) -> Result<Place, ParseError> {
    let place = read_place(cursor)?;
    cursor.require("=")?;
    Ok(place)
}

fn read_call(cursor: &mut Cursor) -> Result<TerminatorKind, ParseError> {
    let destination = read_destination(cursor)?;
    let func = read_operand(cursor)?;
    let args = read_operands(cursor)?;
    let arg_modes = read_modes(cursor)?;
    let arg_handles = read_handles(cursor)?;
    let flags = read_flags(cursor)?;
    Ok(TerminatorKind::Call {
        func,
        args,
        arg_modes,
        arg_handles,
        flags,
        destination,
        target: read_target(cursor)?,
    })
}

fn read_virtual_call(cursor: &mut Cursor) -> Result<TerminatorKind, ParseError> {
    let destination = read_destination(cursor)?;
    cursor.require_word("slot")?;
    let vtable_slot = read_count(cursor, "a vtable slot")?;
    let args = read_operands(cursor)?;
    let arg_modes = read_modes(cursor)?;
    let param_types = read_param_types(cursor)?;
    Ok(TerminatorKind::VirtualCall {
        vtable_slot,
        args,
        arg_modes,
        param_types,
        destination,
        target: read_target(cursor)?,
    })
}

fn read_operands(cursor: &mut Cursor) -> Result<Vec<Operand>, ParseError> {
    cursor.require("(")?;
    read_list(cursor, ")", read_operand)
}

/// Items `read` reads, comma-separated, up to and past `close`.
fn read_list<T>(
    cursor: &mut Cursor,
    close: &str,
    read: impl Fn(&mut Cursor) -> Result<T, ParseError>,
) -> Result<Vec<T>, ParseError> {
    let mut items = Vec::new();
    while !cursor.eat(close) {
        items.push(read(cursor)?);
        if !cursor.eat(",") {
            cursor.require(close)?;
            break;
        }
    }
    Ok(items)
}

/// The list a section introduced by `word` holds; empty when it is left out.
fn read_section<T>(
    cursor: &mut Cursor,
    word: &str,
    read: impl Fn(&mut Cursor) -> Result<T, ParseError>,
) -> Result<Vec<T>, ParseError> {
    if !cursor.eat_word(word) {
        return Ok(Vec::new());
    }
    cursor.require("[")?;
    read_list(cursor, "]", read)
}

fn read_modes(cursor: &mut Cursor) -> Result<Vec<ArgMode>, ParseError> {
    read_section(cursor, "modes", |cursor| {
        let found = if let Token::Word(word) = cursor.next()? {
            MODES.iter().find(|(w, _)| *w == word)
        } else {
            None
        };
        found
            .map(|(_, mode)| *mode)
            .ok_or_else(|| cursor.error_back("expected `borrowed`, `out`, `owned` or `donated`"))
    })
}

fn read_handles(cursor: &mut Cursor) -> Result<Vec<Option<DeviceHandleId>>, ParseError> {
    read_section(cursor, "handles", |cursor| {
        if cursor.eat("-") {
            return Ok(None);
        }
        let handle = read_count(cursor, "a device handle or `-`")?;
        Ok(Some(DeviceHandleId(handle as u64)))
    })
}

fn read_flags(cursor: &mut Cursor) -> Result<CallFlags, ParseError> {
    let words = read_section(cursor, "flags", |cursor| {
        let Token::Word(word) = cursor.next()? else {
            return Err(cursor.error_back("expected a call flag"));
        };
        Ok(word)
    })?;
    let mut flags = CallFlags::default();
    for word in words {
        match word.as_str() {
            "quiet" => flags.quiet = true,
            "unique_receiver" => flags.unique_receiver = true,
            "lends_result" => flags.lends_result = true,
            "unshares" => flags.unshares = true,
            "frame_step" => flags.frame_step = true,
            _ => return Err(cursor.error_back(
                "expected `quiet`, `unique_receiver`, `lends_result`, `unshares` or `frame_step`",
            )),
        }
    }
    flags.overwrites = read_field_set(cursor, "overwrites")?;
    flags.closures_overwrite = read_field_set(cursor, "closures_overwrite")?;
    Ok(flags)
}

/// The fields a call says its callee may overwrite; `None` when it says
/// nothing of them.
fn read_field_set(cursor: &mut Cursor, word: &str) -> Result<Option<FieldSet>, ParseError> {
    let listed = read_section(cursor, word, |cursor| {
        if cursor.eat("-") {
            return Ok(FieldSet::default());
        }
        let field = read_count(cursor, "a field or `-`")?;
        FieldSet::of(field).ok_or_else(|| cursor.error_back("no set holds this field"))
    })?;
    let union =
        (listed.iter().copied().map(Some)).fold(Some(FieldSet::default()), FieldSet::union_known);
    Ok(union.filter(|_| !listed.is_empty()))
}

fn read_param_types(
    cursor: &mut Cursor,
) -> Result<Vec<Option<crate::ast::types::Type>>, ParseError> {
    read_section(cursor, "params", |cursor| {
        if cursor.eat("-") {
            return Ok(None);
        }
        read_type(cursor).map(Some)
    })
}

fn read_target(cursor: &mut Cursor) -> Result<Option<BasicBlock>, ParseError> {
    if !cursor.eat("->") {
        return Ok(None);
    }
    read_block(cursor).map(Some)
}

fn read_launch(cursor: &mut Cursor) -> Result<TerminatorKind, ParseError> {
    let destination = read_destination(cursor)?;
    let kernel = read_operand(cursor)?;
    cursor.require_word("grid")?;
    let grid = read_operand(cursor)?;
    cursor.require_word("block")?;
    let block = read_operand(cursor)?;
    let launch_args = read_captures(cursor)?;
    cursor.require_word("scalars")?;
    let scalar_args = read_operands(cursor)?;
    let mut bounds: [Option<Box<Operand>>; 6] = Default::default();
    for (word, bound) in LAUNCH_BOUNDS.iter().zip(bounds.iter_mut()) {
        if cursor.eat_word(word) {
            *bound = Some(Box::new(read_operand(cursor)?));
        }
    }
    let literal_grid = read_literal_grid(cursor)?;
    let [uniform_bound_x, uniform_bound_y, uniform_bound_z, uniform_start_x, uniform_start_y, uniform_start_z] =
        bounds;
    Ok(TerminatorKind::GpuLaunch {
        kernel,
        grid,
        block,
        launch_args,
        scalar_args,
        uniform_bound_x,
        uniform_bound_y,
        uniform_bound_z,
        uniform_start_x,
        uniform_start_y,
        uniform_start_z,
        literal_grid,
        destination,
        target: read_target(cursor)?,
    })
}

fn read_literal_grid(cursor: &mut Cursor) -> Result<Option<[u32; 3]>, ParseError> {
    if !cursor.eat_word("literal_grid") {
        return Ok(None);
    }
    cursor.require("[")?;
    let sizes = read_list(cursor, "]", |cursor| {
        let n = read_count(cursor, "a grid size")?;
        u32::try_from(n).map_err(|_| cursor.error_back("expected a 32-bit grid size"))
    })?;
    let grid =
        <[u32; 3]>::try_from(sizes).map_err(|_| cursor.error_back("expected three grid sizes"))?;
    Ok(Some(grid))
}

fn read_captures(cursor: &mut Cursor) -> Result<GpuLaunchArgs, ParseError> {
    cursor.require_word("captures")?;
    cursor.require("[")?;
    let captures = read_list(cursor, "]", |cursor| {
        let operand = read_operand(cursor)?;
        let read_only = cursor.eat_word("read_only");
        let narrow = cursor.eat_word("narrow");
        let handle = if cursor.eat_word("handle") {
            Some(DeviceHandleId(read_count(cursor, "a device handle")? as u64))
        } else {
            None
        };
        Ok((operand, read_only, narrow, handle))
    })?;
    let mut args = Vec::new();
    let mut handles = Vec::new();
    let mut read_only = Vec::new();
    let mut narrow = Vec::new();
    for (operand, is_read_only, is_narrow, handle) in captures {
        args.push(operand);
        read_only.push(is_read_only);
        narrow.push(is_narrow);
        handles.push(handle);
    }
    GpuLaunchArgs::new(args, handles, read_only, narrow)
        .map_err(|e| cursor.error_back(&e.to_string()))
}

/// `terminator` with every span in it empty, as a parsed terminator holds
/// them.
pub fn terminator_without_spans(terminator: &Terminator) -> Terminator {
    let operand = operand_without_spans;
    let operands = |list: &[Operand]| list.iter().map(operand_without_spans).collect::<Vec<_>>();
    let kind = match &terminator.kind {
        TerminatorKind::SwitchInt {
            discr,
            targets,
            otherwise,
        } => TerminatorKind::SwitchInt {
            discr: operand(discr),
            targets: targets.clone(),
            otherwise: *otherwise,
        },
        TerminatorKind::Call {
            func,
            args,
            arg_modes,
            arg_handles,
            flags,
            destination,
            target,
        } => TerminatorKind::Call {
            func: operand(func),
            args: operands(args),
            arg_modes: arg_modes.clone(),
            arg_handles: arg_handles.clone(),
            flags: *flags,
            destination: destination.clone(),
            target: *target,
        },
        TerminatorKind::VirtualCall {
            vtable_slot,
            args,
            arg_modes,
            param_types,
            destination,
            target,
        } => TerminatorKind::VirtualCall {
            vtable_slot: *vtable_slot,
            args: operands(args),
            arg_modes: arg_modes.clone(),
            param_types: param_types
                .iter()
                .map(|t| t.as_ref().map(without_spans))
                .collect(),
            destination: destination.clone(),
            target: *target,
        },
        TerminatorKind::GpuLaunch { .. } => launch_without_spans(&terminator.kind),
        TerminatorKind::Goto { .. } | TerminatorKind::Return | TerminatorKind::Unreachable => {
            terminator.kind.clone()
        }
    };
    Terminator::new(kind, Span::default())
}

fn launch_without_spans(kind: &TerminatorKind) -> TerminatorKind {
    let mut kind = kind.clone();
    if let TerminatorKind::GpuLaunch {
        kernel,
        grid,
        block,
        launch_args,
        scalar_args,
        uniform_bound_x,
        uniform_bound_y,
        uniform_bound_z,
        uniform_start_x,
        uniform_start_y,
        uniform_start_z,
        ..
    } = &mut kind
    {
        for operand in [kernel, grid, block] {
            *operand = operand_without_spans(operand);
        }
        for operand in launch_args
            .args_mut()
            .iter_mut()
            .chain(scalar_args.iter_mut())
        {
            *operand = operand_without_spans(operand);
        }
        let bounds = [
            uniform_bound_x,
            uniform_bound_y,
            uniform_bound_z,
            uniform_start_x,
            uniform_start_y,
            uniform_start_z,
        ];
        for bound in bounds.into_iter().flatten() {
            **bound = operand_without_spans(bound);
        }
    }
    kind
}
