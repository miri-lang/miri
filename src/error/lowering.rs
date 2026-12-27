// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Error types for MIR lowering.

use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::{
    Diagnostic, ErrorProperties, RelatedNote, Reportable, BUG_REPORT_URL,
};
use crate::error::syntax::Span;

/// An error produced during MIR lowering, with its source location.
#[derive(Debug, Clone, PartialEq)]
pub struct LoweringError {
    pub kind: LoweringErrorKind,
    pub span: Span,
    /// The (file_path, source_text) `span` indexes into, when the body being
    /// lowered was declared in an imported file rather than the program's own.
    pub source_override: Option<Box<(String, String)>>,
}

/// All possible error variants produced during MIR lowering.
#[derive(Debug, Clone, PartialEq)]
pub enum LoweringErrorKind {
    UnsupportedExpression {
        desc: String,
    },
    UnsupportedStatement {
        desc: String,
    },
    UndefinedVariable {
        name: String,
    },
    TypeNotFound {
        expr_id: usize,
    },
    BreakOutsideLoop,
    ContinueOutsideLoop,
    UnsupportedLhs {
        desc: String,
    },
    UnsupportedOperator {
        op: String,
    },
    UnsupportedRangeType,
    InvalidGpuLaunchArgs {
        expected: usize,
        got: usize,
    },
    UnsupportedType {
        desc: String,
    },
    MissingStructField {
        field: String,
        struct_name: String,
    },
    /// An atomic builtin in a body that runs on the host. Atomics run on the
    /// GPU only. A buffer that is a parameter of the body lives where its
    /// caller put it, so the refusal belongs to a host call of the body rather
    /// than to the body itself.
    AtomicOnHost(AtomicOnHost),
    /// A lowering error identified by a registry code, carrying the specific
    /// message for this occurrence. The code names the family of failure; the
    /// message describes the individual case within it.
    Coded {
        code: DiagnosticCode,
        message: String,
        help: Option<String>,
        /// Further context shown beneath the message, one line each.
        notes: Vec<String>,
    },
}

/// An atomic builtin lowered into a host body.
#[derive(Debug, Clone, PartialEq)]
pub struct AtomicOnHost {
    /// The builtin, as the program spells it (`atomic_add`).
    pub builtin: String,
    /// The name the buffer is read through, when it is a plain name.
    pub buffer: Option<String>,
    /// Whether that name is a parameter of the body holding the call.
    pub is_parameter: bool,
}

impl AtomicOnHost {
    fn properties(&self) -> ErrorProperties {
        let Self {
            builtin, buffer, ..
        } = self;
        let properties = ErrorProperties::simple(DiagnosticCode::TarGpuResidencyViolation);
        match buffer {
            Some(buffer) => properties
                .with_message(format!(
                    "`{builtin}` runs on the GPU only, but `{buffer}` is a host buffer"
                ))
                .with_help(format!(
                    "declare `{buffer}` with `gpu var`, so the code that touches it runs on the GPU"
                )),
            None => properties
                .with_message(format!(
                    "`{builtin}` runs on the GPU only, but its buffer is a host value"
                ))
                .with_help(
                    "pass a buffer declared with `gpu var`, so the code that touches it runs \
                     on the GPU",
                ),
        }
    }
}

impl LoweringErrorKind {
    /// Returns the error code, title, message, and help text for this error kind.
    pub fn properties(&self) -> ErrorProperties {
        match self {
            Self::UnsupportedExpression { desc } => {
                ErrorProperties::simple(DiagnosticCode::MirUnsupportedExpression)
                    .with_message(format!("Unsupported expression: {}", desc))
                    .with_help(
                        "This expression is not yet supported by the compiler. \
                         Try rewriting it using simpler constructs.",
                    )
            }
            Self::UnsupportedStatement { desc } => {
                ErrorProperties::simple(DiagnosticCode::MirUnsupportedStatement)
                    .with_message(format!("Unsupported statement: {}", desc))
                    .with_help(
                        "This statement is not yet supported by the compiler. \
                         Try rewriting it using simpler constructs.",
                    )
            }
            Self::UndefinedVariable { name } => {
                ErrorProperties::simple(DiagnosticCode::MirUndefinedVariable)
                    .with_message(format!("Undefined variable: {}", name))
                    .with_help("Ensure the variable is defined before use.")
            }
            Self::TypeNotFound { .. } => ErrorProperties::simple(DiagnosticCode::MirTypeNotFound)
                .with_message(
                    "Could not determine the type of this expression. \
                     This is an internal compiler error — please report it.",
                )
                .with_help(format!("Please report this at {}", BUG_REPORT_URL)),
            Self::BreakOutsideLoop => ErrorProperties::simple(DiagnosticCode::MirBreakOutsideLoop)
                .with_message("break statement outside of loop")
                .with_help("Move the break statement inside a loop."),
            Self::ContinueOutsideLoop => {
                ErrorProperties::simple(DiagnosticCode::MirContinueOutsideLoop)
                    .with_message("continue statement outside of loop")
                    .with_help("Move the continue statement inside a loop.")
            }
            Self::UnsupportedLhs { desc } => {
                ErrorProperties::simple(DiagnosticCode::MirUnsupportedLeftHandSide)
                    .with_message(format!("Unsupported left-hand side: {}", desc))
                    .with_help("This expression cannot be assigned to.")
            }
            Self::UnsupportedOperator { op } => {
                ErrorProperties::simple(DiagnosticCode::MirUnsupportedOperator)
                    .with_message(format!("Unsupported operator: {}", op))
                    .with_help("Supported operators: +, -, *, /, %, ==, !=, <, >, <=, >=, &&, ||.")
            }
            Self::UnsupportedRangeType => {
                ErrorProperties::simple(DiagnosticCode::MirUnsupportedRangeType)
                    .with_message("Unsupported range type for loop")
                    .with_help("Use exclusive (..) or inclusive (..=) ranges.")
            }
            Self::InvalidGpuLaunchArgs { expected, got } => {
                ErrorProperties::simple(DiagnosticCode::MirInvalidGpuLaunchArguments)
                    .with_message(format!(
                        "GPU launch expects {} arguments, got {}",
                        expected, got
                    ))
                    .with_help(
                        "GPU launch requires exactly 2 arguments: grid and block dimensions.",
                    )
            }
            Self::UnsupportedType { desc } => {
                ErrorProperties::simple(DiagnosticCode::MirUnsupportedType)
                    .with_message(format!("Unsupported type: {}", desc))
                    .with_help(
                        "This type is not yet supported by the compiler. \
                     Use a supported type instead.",
                    )
            }
            Self::MissingStructField { field, struct_name } => {
                ErrorProperties::simple(DiagnosticCode::MirMissingStructField)
                    .with_message(format!(
                        "Missing field '{}' in struct '{}' constructor",
                        field, struct_name
                    ))
                    .with_help("Provide a value for all required struct fields.")
            }
            Self::AtomicOnHost(atomic) => atomic.properties(),
            Self::Coded {
                code,
                message,
                help,
                notes: _,
            } => crate::error::diagnostic::coded_properties(*code, message, help),
        }
    }
}

impl LoweringError {
    /// Creates a new lowering error of the given kind at the given span.
    pub fn new(kind: LoweringErrorKind, span: Span) -> Self {
        Self {
            kind,
            span,
            source_override: None,
        }
    }

    /// Creates a lowering error under the given registry code.
    pub fn coded(code: DiagnosticCode, message: String, span: Span, help: Option<String>) -> Self {
        Self::new(
            LoweringErrorKind::Coded {
                code,
                message,
                help,
                notes: Vec::new(),
            },
            span,
        )
    }

    /// Creates the refusal of an atomic builtin lowered into a host body.
    pub fn atomic_on_host(atomic: AtomicOnHost, span: Span) -> Self {
        Self::new(LoweringErrorKind::AtomicOnHost(atomic), span)
    }

    /// The atomic this error refuses when its buffer is a parameter of the
    /// host body holding it: only a host call of that body can be refused.
    pub fn host_atomic_on_parameter(&self) -> Option<&AtomicOnHost> {
        let LoweringErrorKind::AtomicOnHost(atomic) = &self.kind else {
            return None;
        };
        atomic.is_parameter.then_some(atomic)
    }

    /// This error rendered against `source` — the (file_path, source_text) of
    /// the body it was raised in — unless a nested body already named its own.
    pub fn in_source(mut self, source: Option<(String, String)>) -> Self {
        if self.source_override.is_none() {
            self.source_override = source.map(Box::new);
        }
        self
    }

    /// This error with `note` shown beneath its message. Only a coded error
    /// carries notes; any other kind is returned as it was.
    pub fn with_note(mut self, note: String) -> Self {
        if let LoweringErrorKind::Coded { notes, .. } = &mut self.kind {
            notes.push(note);
        }
        self
    }

    /// Creates a lowering error for a broken *internal* invariant.
    ///
    /// The user cannot act on these: they mean lowering produced something
    /// malformed, so the only useful response is a bug report. The message is
    /// marked as an internal compiler error and the help carries the report
    /// URL, matching how [`LoweringErrorKind::TypeNotFound`] presents itself.
    /// Routing every such site through this constructor is what stops the
    /// marking from being forgotten at the next one.
    pub fn internal(code: DiagnosticCode, message: impl std::fmt::Display, span: Span) -> Self {
        Self::coded(
            code,
            format!("internal compiler error: {}", message),
            span,
            Some(format!("Please report this at {}", BUG_REPORT_URL)),
        )
    }

    /// Creates an unsupported expression error.
    pub fn unsupported_expression(desc: impl Into<String>, span: Span) -> Self {
        Self::new(
            LoweringErrorKind::UnsupportedExpression { desc: desc.into() },
            span,
        )
    }

    /// Creates an unsupported statement error.
    pub fn unsupported_statement(desc: impl Into<String>, span: Span) -> Self {
        Self::new(
            LoweringErrorKind::UnsupportedStatement { desc: desc.into() },
            span,
        )
    }

    /// Creates an undefined variable error.
    pub fn undefined_variable(name: impl Into<String>, span: Span) -> Self {
        Self::new(
            LoweringErrorKind::UndefinedVariable { name: name.into() },
            span,
        )
    }

    /// Creates a type-not-found error for the given expression ID.
    pub fn type_not_found(expr_id: usize, span: Span) -> Self {
        Self::new(LoweringErrorKind::TypeNotFound { expr_id }, span)
    }

    /// Creates a break-outside-loop error.
    pub fn break_outside_loop(span: Span) -> Self {
        Self::new(LoweringErrorKind::BreakOutsideLoop, span)
    }

    /// Creates a continue-outside-loop error.
    pub fn continue_outside_loop(span: Span) -> Self {
        Self::new(LoweringErrorKind::ContinueOutsideLoop, span)
    }

    /// Creates an unsupported left-hand side error.
    pub fn unsupported_lhs(desc: impl Into<String>, span: Span) -> Self {
        Self::new(
            LoweringErrorKind::UnsupportedLhs { desc: desc.into() },
            span,
        )
    }

    /// Creates an unsupported operator error.
    pub fn unsupported_operator(op: impl Into<String>, span: Span) -> Self {
        Self::new(
            LoweringErrorKind::UnsupportedOperator { op: op.into() },
            span,
        )
    }

    /// Creates an unsupported range type error.
    pub fn unsupported_range_type(span: Span) -> Self {
        Self::new(LoweringErrorKind::UnsupportedRangeType, span)
    }

    /// Creates an invalid GPU launch arguments error.
    pub fn invalid_gpu_launch_args(expected: usize, got: usize, span: Span) -> Self {
        Self::new(
            LoweringErrorKind::InvalidGpuLaunchArgs { expected, got },
            span,
        )
    }

    /// Creates an unsupported type error.
    pub fn unsupported_type(desc: impl Into<String>, span: Span) -> Self {
        Self::new(
            LoweringErrorKind::UnsupportedType { desc: desc.into() },
            span,
        )
    }

    /// Creates a missing struct field error.
    pub fn missing_struct_field(
        field: impl Into<String>,
        struct_name: impl Into<String>,
        span: Span,
    ) -> Self {
        Self::new(
            LoweringErrorKind::MissingStructField {
                field: field.into(),
                struct_name: struct_name.into(),
            },
            span,
        )
    }

    /// Formats this error for terminal display using the given source code.
    pub fn report(&self, source: &str) -> String {
        Reportable::report(self, source)
    }
}

impl Reportable for LoweringError {
    fn to_diagnostic(&self) -> Diagnostic {
        let mut diagnostic = Diagnostic::from_props(
            self.kind.properties(),
            Some(self.span),
            self.source_override.as_deref().cloned(),
        );
        if let LoweringErrorKind::Coded { notes, .. } = &self.kind {
            diagnostic
                .notes
                .extend(notes.iter().map(|note| RelatedNote {
                    message: note.clone(),
                    span: None,
                }));
        }
        diagnostic
    }
}

impl std::fmt::Display for LoweringError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let props = self.kind.properties();
        write!(f, "{}", props.message.as_deref().unwrap_or(props.title))
    }
}

impl std::error::Error for LoweringError {}
