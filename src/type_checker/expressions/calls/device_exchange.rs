// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Whether a call exchanging two values may exchange two device buffers.
//!
//! The function marked `@exchanges` takes two `out` arguments. Handed two
//! `gpu var` buffers of one type and size, the call exchanges which buffer
//! each name denotes and moves no element, so it is the one host function
//! that takes a device buffer without reading it. Anything else that lives on
//! the device has no buffer of its own to hand over, and a pair of a device
//! buffer and a host value would have to move elements: each is refused here,
//! naming the declaration that makes the exchange possible.

use crate::ast::expression::Expression;
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::type_checker::body_writes::argument_value;
use crate::type_checker::context::Context;
use crate::type_checker::diagnostics::spelled;
use crate::type_checker::type_mismatch::TypeSides;
use crate::type_checker::utils::captured_buffer_element;
use crate::type_checker::TypeChecker;

/// One argument of an exchange, as the exchange sees it.
enum Exchanged<'e> {
    /// A whole `gpu let` or `gpu var` array.
    Buffer(String, Type),
    /// A device value that is no buffer bound under a name of its own: a
    /// scalar, a struct, or a field of one.
    OtherDevice(String),
    /// A device value whose declaration was refused, so its type is unknown.
    Untyped,
    /// A value the host holds.
    Host(&'e Expression),
}

impl TypeChecker {
    /// Whether a call of `callee` exchanges its two `out` arguments: the
    /// function it names is declared `@exchanges`.
    pub fn exchanges_its_arguments(&self, callee: &Expression) -> bool {
        self.declaration_called_by(callee)
            .is_some_and(|declared| self.fn_analysis.exchanging_functions.contains(declared))
    }

    /// Refuses an exchange of `args` that reaches the device and is not one of
    /// two device buffers of one type and size. Answers whether it refused.
    pub(super) fn refuse_device_exchange(
        &mut self,
        args: &[Expression],
        context: &Context,
    ) -> bool {
        let [first, second] = args else {
            return false;
        };
        let (first, second) = (argument_value(first).0, argument_value(second).0);
        let sides = (
            self.exchanged(first, context),
            self.exchanged(second, context),
        );
        match sides {
            (Exchanged::Host(_), Exchanged::Host(_)) => false,
            (Exchanged::Untyped, _) | (_, Exchanged::Untyped) => true,
            (Exchanged::OtherDevice(name), _) => self.refuse_exchange_of_no_buffer(&name, first),
            (_, Exchanged::OtherDevice(name)) => self.refuse_exchange_of_no_buffer(&name, second),
            (Exchanged::Buffer(buffer, ty), Exchanged::Host(host))
            | (Exchanged::Host(host), Exchanged::Buffer(buffer, ty)) => {
                self.refuse_exchange_across_residency((&buffer, &ty), host)
            }
            (Exchanged::Buffer(_, kept), Exchanged::Buffer(other, found)) => {
                !self.out_types_agree(&kept, &found, context)
                    && self.refuse_exchange_of_unlike_buffers(&kept, (&other, &found), second)
            }
        }
    }

    fn exchanged<'e>(&self, value: &'e Expression, context: &Context) -> Exchanged<'e> {
        let Some(name) = self.gpu_resident_identifier(value, context) else {
            return Exchanged::Host(value);
        };
        let is_field = name.contains('.');
        match context.resolve_info(&name) {
            Some(info) if matches!(info.ty.kind, TypeKind::Error) => Exchanged::Untyped,
            Some(info) if !is_field && captured_buffer_element(&info.ty.kind).is_some() => {
                Exchanged::Buffer(name.into_owned(), info.ty.clone())
            }
            _ => Exchanged::OtherDevice(name.into_owned()),
        }
    }

    fn refuse_exchange_of_no_buffer(&mut self, name: &str, argument: &Expression) -> bool {
        self.report_error_with_help(
            DiagnosticCode::TarGpuResidencyViolation,
            format!(
                "'{name}' is not a device buffer with a name of its own, so its value cannot be exchanged with another's on the device"
            ),
            argument.span,
            "only two `gpu var` arrays are exchanged on the device: declare each value as one, e.g. `gpu var next = Array<f32, 4>()`"
                .to_string(),
        );
        true
    }

    fn refuse_exchange_across_residency(
        &mut self,
        (buffer, ty): (&str, &Type),
        host: &Expression,
    ) -> bool {
        self.report_error_with_help(
            DiagnosticCode::TarGpuResidencyViolation,
            format!(
                "'{buffer}' is a device buffer and the value it is exchanged with is held by the host: an exchange moves no element between the two"
            ),
            host.span,
            format!(
                "exchange '{buffer}' with another `gpu var` of type `{}`, or copy one way with an assignment: `{buffer} = values` writes the device buffer, `values = {buffer}` reads it back",
                spelled(ty)
            ),
        );
        true
    }

    fn refuse_exchange_of_unlike_buffers(
        &mut self,
        kept: &Type,
        (name, found): (&str, &Type),
        argument: &Expression,
    ) -> bool {
        let wanted = spelled(kept);
        self.report_type_mismatch(
            DiagnosticCode::TypTypeMismatch,
            format!(
                "two device buffers are exchanged only at one type and size: expected {wanted}, got {}",
                spelled(found)
            ),
            argument.span,
            TypeSides::of(kept, found),
            format!("declare '{name}' with the type and size of the other: `gpu var {name} = {wanted}()`"),
        );
        true
    }
}
