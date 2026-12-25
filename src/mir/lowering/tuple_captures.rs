// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A tuple a `forall` kernel reads.
//!
//! A device has no tuple, so a kernel reads a tuple through its elements. A
//! body specialized for its gpu-resident arguments hands its `forall` such a
//! tuple when one of its host arguments is one: the type checker checked the
//! body as a host loop, where a tuple is an ordinary value.
//!
//! On the launching side each element is read into a local of its own
//! ([`hold_tuple_elements`]), and that local is the capture the launch passes:
//! a scalar element travels in a uniform lane, and a buffer element is a host
//! buffer the launch uploads a copy of, as it uploads any host buffer. The
//! locals end right after the launch.
//!
//! Inside the kernel the tuple's name is bound to a local that stands in for
//! it while the body lowers ([`bind_tuple_names`]). Every place that reads an
//! element through the stand-in is then redirected to that element's kernel
//! parameter, and the stand-in, read by nothing, is removed from the kernel
//! ([`resolve_tuple_elements`]). A kernel that reads the tuple whole, rather
//! than an element of it, is refused: there is no device value to hand it.

use crate::ast::type_arguments::argument_type_marked;
use crate::ast::types::{Type, TypeKind};
use crate::error::lowering::LoweringError;
use crate::error::syntax::Span;
use crate::mir::place::PlaceContext;
use crate::mir::visitor::MutVisitor;
use crate::mir::{
    BasicBlock, Body, FlagOf, Local, LocalDecl, Operand, Place, PlaceElem, Rvalue,
    Statement as MirStatement, StatementKind as MirStatementKind,
};

use super::context::{LoweringContext, NameBinding};

/// A tuple a kernel captures: the name the kernel reads it by, its type, and
/// the capture name each element reaches the kernel by, in element order. An
/// element that is itself a tuple is a tuple capture of its own under that
/// name.
#[derive(Debug, Clone)]
pub(super) struct TupleCapture {
    pub(super) name: String,
    pub(super) ty: Type,
    pub(super) elements: Vec<String>,
}

/// One element of a captured tuple, held for the launch: its capture name,
/// the launching body's local holding it, and its type.
pub(super) struct HeldElement {
    pub(super) name: String,
    pub(super) local: Local,
    pub(super) ty: Type,
}

/// The name element `index` of the captured tuple `tuple` reaches the kernel
/// by. A source identifier never holds a `.`, so it names no other binding.
fn element_capture_name(tuple: &str, index: usize) -> String {
    format!("{tuple}.{index}")
}

/// Reads each element of the tuple `name`, held in `local` of type `ty`, into
/// a local of its own in the launching body, and returns the tuple's record
/// with the held elements. `None` when `ty` is not a tuple.
pub(super) fn hold_tuple_elements(
    ctx: &mut LoweringContext,
    name: &str,
    (local, ty): (Local, &Type),
    span: Span,
) -> Option<(TupleCapture, Vec<HeldElement>)> {
    let TypeKind::Tuple(arguments) = &ty.kind else {
        return None;
    };
    let mut held = Vec::with_capacity(arguments.len());
    for (index, argument) in arguments.iter().enumerate() {
        let element_ty = argument_type_marked(argument)?;
        let element = ctx.push_temp(element_ty.clone(), span);
        let mut read = Place::new(local);
        read.projection.push(PlaceElem::Field(index));
        ctx.push_statement(MirStatement {
            kind: MirStatementKind::Assign(Place::new(element), Rvalue::Use(Operand::Copy(read))),
            span,
        });
        held.push(HeldElement {
            name: element_capture_name(name, index),
            local: element,
            ty: element_ty,
        });
    }
    let capture = TupleCapture {
        name: name.to_string(),
        ty: ty.clone(),
        elements: held.iter().map(|element| element.name.clone()).collect(),
    };
    Some((capture, held))
}

/// A captured tuple inside the kernel: the local standing in for it while the
/// body lowers, and the local each of its elements is read from.
pub(super) struct TupleBinding {
    name: String,
    stand_in: Local,
    elements: Vec<Local>,
}

/// Binds the name of each tuple in `tuples` to a stand-in local of the
/// kernel, and finds the local each element is read from: the element's
/// kernel parameter, or the stand-in of an element that is a tuple itself.
///
/// An element's parameter is given no source name, so the backend names it as
/// it names any parameter without one; its capture name would turn into a
/// device identifier a source binding can also turn into.
pub(super) fn bind_tuple_names(
    ctx: &mut LoweringContext,
    tuples: &[TupleCapture],
    span: Span,
) -> Result<Vec<TupleBinding>, LoweringError> {
    let stand_ins: Vec<Local> = tuples
        .iter()
        .map(|tuple| {
            let stand_in = ctx.push_temp(tuple.ty.clone(), span);
            ctx.bind_local_name(tuple.name.clone(), stand_in);
            stand_in
        })
        .collect();
    tuples
        .iter()
        .zip(stand_ins)
        .map(|(tuple, stand_in)| {
            let elements = tuple
                .elements
                .iter()
                .map(|element| element_local(ctx, element, tuples, span))
                .collect::<Result<_, _>>()?;
            Ok(TupleBinding {
                name: tuple.name.clone(),
                stand_in,
                elements,
            })
        })
        .collect()
}

/// The kernel local the element `name` is read from. A leaf element's
/// parameter loses its source name; a tuple element's stand-in keeps it.
fn element_local(
    ctx: &mut LoweringContext,
    name: &str,
    tuples: &[TupleCapture],
    span: Span,
) -> Result<Local, LoweringError> {
    let Some(NameBinding::Local(local)) = ctx.resolve_name(name) else {
        return Err(LoweringError::unsupported_expression(
            format!("forall: the kernel has no parameter for the tuple element '{name}'"),
            span,
        ));
    };
    let local = *local;
    if !tuples.iter().any(|tuple| tuple.name == name) {
        ctx.body.local_decls[local.0].name = None;
    }
    Ok(local)
}

/// Redirects every place of `kernel` that reads an element through a tuple's
/// stand-in to the element's own local, outer tuples first so an element read
/// through a nested tuple reaches its leaf, then removes the stand-ins.
pub(super) fn resolve_tuple_elements(
    kernel: &mut Body,
    bindings: &[TupleBinding],
    span: Span,
) -> Result<(), LoweringError> {
    for binding in bindings {
        let mut redirect = ElementRedirect {
            binding,
            reads_whole: false,
        };
        redirect.visit_body(kernel);
        if redirect.reads_whole {
            return Err(LoweringError::unsupported_expression(
                format!(
                    "forall: the kernel reads the tuple '{}' whole; a kernel reads a tuple \
                     through its elements",
                    binding.name
                ),
                span,
            ));
        }
    }
    let mut stand_ins: Vec<Local> = bindings.iter().map(|binding| binding.stand_in).collect();
    stand_ins.sort_unstable_by(|a, b| b.cmp(a));
    for stand_in in stand_ins {
        remove_unread_local(kernel, stand_in);
    }
    Ok(())
}

/// Rewrites `stand_in.k rest` to `element_k rest`, and notes any other read of
/// the stand-in.
struct ElementRedirect<'b> {
    binding: &'b TupleBinding,
    reads_whole: bool,
}

impl MutVisitor for ElementRedirect<'_> {
    fn visit_place(&mut self, place: &mut Place, _context: PlaceContext, _location: BasicBlock) {
        if place.local != self.binding.stand_in {
            return;
        }
        let element = match place.projection.first() {
            Some(PlaceElem::Field(index)) => self.binding.elements.get(*index).copied(),
            Some(PlaceElem::Index(..) | PlaceElem::Deref) | None => None,
        };
        match element {
            Some(element) => {
                place.local = element;
                place.projection.remove(0);
            }
            None => self.reads_whole = true,
        }
    }
}

/// Removes `local`, which nothing in `body` reads, by moving the body's last
/// local into its slot and renaming every mention of the last local.
fn remove_unread_local(body: &mut Body, local: Local) {
    let Some(last) = body.local_decls.len().checked_sub(1).map(Local) else {
        return;
    };
    if last != local {
        LocalRename {
            from: last,
            to: local,
        }
        .visit_body(body);
        body.local_decls.swap(local.0, last.0);
    }
    body.local_decls.pop();
}

/// Renames every mention of `from` to `to`.
struct LocalRename {
    from: Local,
    to: Local,
}

impl LocalRename {
    fn rename(&self, local: &mut Local) {
        if *local == self.from {
            *local = self.to;
        }
    }
}

impl MutVisitor for LocalRename {
    fn visit_local(&mut self, local: &mut Local, _context: PlaceContext, _location: BasicBlock) {
        self.rename(local);
    }

    fn visit_local_decl(&mut self, _local: Local, decl: &mut LocalDecl) {
        if let Some(holder) = decl.holds_for.as_mut() {
            self.rename(holder);
        }
        match decl.flag_of.as_mut() {
            Some(FlagOf::Drop(binding)) => self.rename(binding),
            Some(FlagOf::Stale(_)) | None => {}
        }
    }
}
