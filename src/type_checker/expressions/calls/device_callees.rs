// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The functions and methods device code calls, judged as device code once
//! every body is checked, since a callee may be declared after the body
//! holding the call.
//!
//! The bodies a call runs are the ones the shared resolver names
//! ([`CallResolver`]): the function a name resolved to, or the method its
//! receiver's type runs, a static method or an enum's included. Each body
//! those bodies call in turn runs on the device too, so the checks walk that
//! whole group, functions and methods alike:
//!
//! - no function of the group reads a binding of a body around it, and each
//!   helper a body of the group declares, a lambda bound by `let` included,
//!   is compiled as a function of its own
//!   ([`TypeChecker::device_nested_function`]);
//! - no chain of calls from the callee comes back to a body already on it;
//! - the callee's own body calls no host-only function.
//!
//! Each refusal points at the device code's call, in the file it is written in.
//! One of a call a `forall` makes on the host, in a function compiled once more
//! for the device buffers it is handed, is kept for the lowering of that copy
//! ([`TypeChecker::launch_refusal`]).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::nested_capture_refusal;
use crate::ast::expression::Expression;
use crate::ast::formatter::expression_text;
use crate::ast::statement::{Statement, StatementKind};
use crate::ast::Program;
use crate::diagnostics::DiagnosticCode;
use crate::type_checker::call_targets::{CallResolver, CallTarget, KnownBodies};
use crate::type_checker::ending_calls::{each_call_site, CallSite};
use crate::type_checker::escape_analysis::FunctionId;
use crate::type_checker::function_analysis::NestedCapture;
use crate::type_checker::held_sources::SourceOverride;
use crate::type_checker::type_identities::DeclaredNames;
use crate::type_checker::{
    top_level_statements, DeclaredFunction, DeviceRefusal, FnResidency, TypeChecker,
};

/// A callee device code calls, whose signature the call has judged, and
/// whose bodies are judged once every body is checked.
#[derive(Debug)]
pub(crate) struct DeviceCallee {
    /// The callee as the call writes it: what the bodies the call runs are
    /// resolved from, and where a refusal points.
    callee: Expression,
    /// The file the call is written in; `None` for the program's own.
    source: Option<Rc<SourceOverride>>,
    /// The function whose `forall` makes the call, when that loop is device
    /// code only in a copy of the function compiled for the device buffers it
    /// is handed; `None` for a call device code makes as it is written.
    launcher: Option<DeclaredFunction>,
}

impl DeviceCallee {
    pub(super) fn new(
        callee: &Expression,
        source: Option<Rc<SourceOverride>>,
        launcher: Option<DeclaredFunction>,
    ) -> Self {
        Self {
            callee: callee.clone(),
            source,
            launcher,
        }
    }
}

/// What the bodies a device call runs were found to do.
struct DeviceVerdict {
    /// How a refusal names the callee.
    name: String,
    /// The first function of the group reading a binding of a body around
    /// it, the binding it reads, and whether it is the callee itself.
    capture: Option<(DeclaredFunction, NestedCapture, bool)>,
    /// The helpers bodies of the group declare, by declaring statement.
    helpers: Vec<(usize, DeclaredFunction)>,
    /// Whether a chain of calls from the callee comes back to a body on it.
    is_recursive: bool,
    /// Whether the callee's own body calls a host-only function.
    calls_host: bool,
}

/// The bodies device code may run, by identity, and the resolver naming
/// the bodies each call in them runs.
struct DeviceBodies<'a> {
    checker: &'a TypeChecker,
    bodies: &'a HashMap<FunctionId, &'a Statement>,
    resolver: CallResolver<'a>,
}

impl TypeChecker {
    /// Judges the bodies each call device code makes runs, now that every
    /// body is checked, and reports at the call in the file it is written in.
    pub(crate) fn validate_device_callees(&mut self, program: &Program) {
        let mut callees = std::mem::take(&mut self.device_callees);
        // Only a launch-safe function is compiled for device buffers.
        callees.retain(|_, callee| {
            (callee.launcher.as_ref()).is_none_or(|launcher| {
                self.fn_analysis.fn_residencies.get(launcher) == Some(&FnResidency::GpuLaunchSafe)
            })
        });
        if callees.is_empty() {
            return;
        }
        let verdicts: Vec<(DeviceCallee, DeviceVerdict)> = {
            let bodies = self.device_bodies(program);
            let known: HashSet<&FunctionId> = bodies.keys().collect();
            let walk = DeviceBodies {
                checker: self,
                bodies: &bodies,
                resolver: CallResolver {
                    types: &self.type_table.types,
                    type_defs: &self.type_table.global_type_definitions,
                    callees: &self.fn_analysis.declared_callees,
                    bodies: KnownBodies::Analysed(&known),
                },
            };
            (callees.into_values())
                .map(|callee| {
                    let verdict = walk.verdict(&callee.callee);
                    (callee, verdict)
                })
                .collect()
        };
        for (callee, verdict) in verdicts {
            self.apply_device_verdict(&callee, verdict);
        }
    }

    /// Every body device code may reach, by identity: each function's, a
    /// function a body declares included, and each method's, a trait's
    /// default included, of the program and every module it imports.
    fn device_bodies<'s>(&'s self, program: &'s Program) -> HashMap<FunctionId, &'s Statement> {
        let mut bodies: HashMap<FunctionId, &Statement> = (self.fn_analysis.function_bodies)
            .iter()
            .map(|(declared, body)| (FunctionId::Declared(declared.clone()), body.as_ref()))
            .collect();
        let names = self.declared_names();
        let statements = top_level_statements(program).chain(&self.imported_statements);
        collect_method_bodies(statements, &names, &mut bodies);
        bodies
    }

    /// Reports what `verdict` found of the bodies the call of `callee` runs,
    /// or keeps it for the copy of the function making the call that runs it
    /// on the device; else records the helpers they declare for lowering to
    /// compile.
    fn apply_device_verdict(&mut self, callee: &DeviceCallee, mut verdict: DeviceVerdict) {
        let helpers = std::mem::take(&mut verdict.helpers);
        let Some(refusal) = verdict.refusal() else {
            (self.fn_analysis.device_nested_functions).extend(helpers);
            return;
        };
        let DeviceCallee {
            callee,
            source,
            launcher,
        } = callee;
        if launcher.is_some() {
            (self.fn_analysis.launch_refusals).insert(callee.id, refusal);
            return;
        }
        let DeviceRefusal {
            code,
            message,
            help,
        } = refusal;
        self.report_in_source(source.as_deref(), |this| match help {
            Some(help) => this.report_error_with_help(code, message, callee.span, help),
            None => this.report_error(code, message, callee.span),
        });
    }
}

impl DeviceVerdict {
    /// Why device code cannot make the call, when it cannot.
    fn refusal(&self) -> Option<DeviceRefusal> {
        if let Some((member, captured, is_callee)) = &self.capture {
            let (message, help) = nested_capture_refusal(&self.name, member, *is_callee, captured);
            return Some(DeviceRefusal {
                code: DiagnosticCode::TarGpuCodeRestriction,
                message,
                help: Some(help),
            });
        }
        let (code, message) = if self.is_recursive {
            (
                DiagnosticCode::TarGpuCodeRestriction,
                "recursion is not allowed in GPU code",
            )
        } else if self.calls_host {
            (
                DiagnosticCode::TarGpuIncompatibleSignature,
                "Function calls host-only intrinsic which is not GPU-compatible",
            )
        } else {
            return None;
        };
        Some(DeviceRefusal {
            code,
            message: message.to_string(),
            help: None,
        })
    }
}

impl DeviceBodies<'_> {
    /// What the bodies a call of `callee` runs do on the device.
    fn verdict(&self, callee: &Expression) -> DeviceVerdict {
        let roots = self.bodies_called(callee);
        let name = if let [FunctionId::Declared(declared)] = roots.as_slice() {
            declared.name.clone()
        } else {
            expression_text(callee)
        };
        let group = self.group(&roots);
        let analysis = &self.checker.fn_analysis;
        let capture = (group.iter()).find_map(|member| {
            let FunctionId::Declared(declared) = member else {
                return None;
            };
            let captured = analysis.nested_captures.get(declared)?;
            Some((declared.clone(), captured.clone(), roots.contains(member)))
        });
        let helpers = (group.iter())
            .filter_map(|member| match member {
                FunctionId::Declared(declared) => Some((declared.nested?, declared.clone())),
                FunctionId::Free(_) | FunctionId::Method { .. } => None,
            })
            .collect();
        let mut finished = HashSet::new();
        let is_recursive =
            (roots.iter()).any(|root| self.reaches_recursion(root, &mut Vec::new(), &mut finished));
        let calls_host = (roots.iter()).any(|root| self.body_calls_host(root));
        DeviceVerdict {
            name,
            capture,
            helpers,
            is_recursive,
            calls_host,
        }
    }

    /// The bodies a call of `callee` runs that device code may reach.
    fn bodies_called(&self, callee: &Expression) -> Vec<FunctionId> {
        if let Some(lambda) = self.checker.fn_analysis.lambda_callees.get(&callee.id) {
            return vec![FunctionId::Declared(lambda.clone())];
        }
        let bodies = match self.resolver.call(callee, |_| false) {
            CallTarget::Function(function) => vec![function],
            CallTarget::Method(method) => method.bodies,
            CallTarget::Bound(_)
            | CallTarget::ParameterMethod(..)
            | CallTarget::Field(_)
            | CallTarget::Opaque
            | CallTarget::Unnamed => Vec::new(),
        };
        (bodies.into_iter())
            .filter(|body| self.bodies.contains_key(body))
            .collect()
    }

    /// Each body the body of `function` calls, as its calls and operators
    /// name them, that device code may reach.
    fn calls_from(&self, function: &FunctionId) -> Vec<FunctionId> {
        let Some(body) = self.bodies.get(function) else {
            return Vec::new();
        };
        let mut called = Vec::new();
        each_call_site(body, &mut |site| match site {
            CallSite::Call(_, callee, _) => called.extend(self.bodies_called(callee)),
            CallSite::Operator(left, op, right) => {
                let operator = self.resolver.operator((left, &op, right));
                let bodies = operator.into_iter().flat_map(|call| call.method.bodies);
                called.extend(bodies.filter(|body| self.bodies.contains_key(body)));
            }
            CallSite::Loop(..)
            | CallSite::Store(..)
            | CallSite::Match(..)
            | CallSite::Lambda(_) => {}
        });
        called
    }

    /// `roots` followed by every body they call or read, directly or through
    /// one another, each once and nearest first: the bodies device code
    /// calling `roots` runs.
    fn group(&self, roots: &[FunctionId]) -> Vec<FunctionId> {
        let mut group = roots.to_vec();
        let mut seen: HashSet<FunctionId> = roots.iter().cloned().collect();
        let mut next = 0;
        while let Some(member) = group.get(next) {
            let mut reached = self.calls_from(member);
            if let FunctionId::Declared(declared) = member {
                let reads = self.checker.fn_analysis.function_reads.get(declared);
                let reads = reads.into_iter().flatten().cloned();
                reached.extend(reads.map(FunctionId::Declared));
            }
            group.extend(reached.into_iter().filter(|body| seen.insert(body.clone())));
            next += 1;
        }
        group
    }

    /// Whether a chain of calls from `function` comes back to a body on
    /// `path`, the chain that reached it, or to one on its own chain.
    /// `finished` holds the bodies already walked to the end, which reach
    /// no recursion.
    fn reaches_recursion(
        &self,
        function: &FunctionId,
        path: &mut Vec<FunctionId>,
        finished: &mut HashSet<FunctionId>,
    ) -> bool {
        if path.contains(function) {
            return true;
        }
        if finished.contains(function) {
            return false;
        }
        path.push(function.clone());
        let recursive = (self.calls_from(function).iter())
            .any(|callee| self.reaches_recursion(callee, path, finished));
        path.pop();
        finished.insert(function.clone());
        recursive
    }

    /// Whether the body of `function` calls a host-only function.
    fn body_calls_host(&self, function: &FunctionId) -> bool {
        let Some(body) = self.bodies.get(function) else {
            return false;
        };
        let mut found = false;
        self.checker.scan_for_host_calls(body, &mut found);
        found
    }
}

/// Records the body of every method `statements` declare under the method's
/// identity: the type declaring it, as `names` gives its identity, and its
/// own name.
fn collect_method_bodies<'s>(
    statements: impl IntoIterator<Item = &'s Statement>,
    names: &DeclaredNames<'_>,
    bodies: &mut HashMap<FunctionId, &'s Statement>,
) {
    for statement in statements {
        let (name, methods) = match &statement.node {
            StatementKind::Class(class) => (class.name.as_ref(), class.body.as_slice()),
            StatementKind::Struct(name, _, _, methods, _, _)
            | StatementKind::Trait(name, _, _, methods, _, _)
            | StatementKind::Enum(name, _, _, methods, _, _) => (name.as_ref(), methods.as_slice()),
            StatementKind::Block(inner) => {
                collect_method_bodies(inner, names, bodies);
                continue;
            }
            StatementKind::Expression(_)
            | StatementKind::Return(_)
            | StatementKind::Variable(..)
            | StatementKind::If(..)
            | StatementKind::While(..)
            | StatementKind::For(..)
            | StatementKind::GpuFrame(..)
            | StatementKind::GpuFrameBlock(_)
            | StatementKind::Forall { .. }
            | StatementKind::FunctionDeclaration(_)
            | StatementKind::Empty
            | StatementKind::Break
            | StatementKind::Continue
            | StatementKind::Use(..)
            | StatementKind::Type(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..) => continue,
        };
        let Some(owner) = names.declared(name) else {
            continue;
        };
        for method in methods {
            if let StatementKind::FunctionDeclaration(declaration) = &method.node {
                if let Some(body) = declaration.body.as_deref() {
                    bodies.insert(FunctionId::method(owner, &declaration.name), body);
                }
            }
        }
    }
}
