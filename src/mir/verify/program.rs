// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every verifier run over a whole lowered program, gathered into one report.

use std::collections::{HashMap, HashSet};

use super::receiver_overwrites::ReceiverOverwrites;
use super::VerificationViolation;
use crate::ast::BuiltinCollectionKind;
use crate::mir::dispatch::VtableLayout;
use crate::mir::facts::{ProgramFacts, StaleFact};
use crate::mir::symbol::Symbol;
use crate::mir::type_facts::DropHookReach;
use crate::type_checker::context::{ClassDefinition, TypeDefinition};
use crate::type_checker::utils::{Instantiations, ResourceTypes};

/// The type table the verifiers read declarations from.
type TypeDefinitions = HashMap<String, TypeDefinition>;

/// What the verifiers found, one line per violation, each naming the
/// function it was found in.
#[derive(Debug, Default)]
pub struct ProgramReport {
    pub lines: Vec<String>,
    /// How many functions the lines name.
    pub functions: usize,
}

impl ProgramReport {
    /// The report of `violations`, each naming the function it was found in.
    pub fn of(violations: Vec<(String, VerificationViolation)>) -> Self {
        let functions = (violations.iter().map(|(name, _)| name))
            .collect::<HashSet<_>>()
            .len();
        let lines = (violations.iter())
            .map(|(name, v)| format!("  fn {}: {}", name, v))
            .collect();
        Self { lines, functions }
    }

    /// Add a line for each vtable slot found pointing at a copy of a generic
    /// method; a slot belongs to no function, so the count of functions the
    /// report names is unchanged.
    pub fn add_slot_violations(&mut self, found: Vec<super::SlotViolation>) {
        self.lines.extend(
            found
                .into_iter()
                .map(|violation| format!("  vtable: {violation}")),
        );
    }

    /// Add a line for each instance lowering compiled a body for that
    /// ownership was not decided over; an instance belongs to no function,
    /// so the count of functions the report names is unchanged.
    pub fn add_agreement_gaps(&mut self, found: Vec<super::AgreementGap>) {
        self.lines
            .extend(found.into_iter().map(|gap| format!("  {gap}")));
    }

    /// Add a line for each body that does not read back from its text form
    /// ([`crate::mir::text::round_trip_failures`]); each line names its
    /// body.
    pub fn add_text_failures(&mut self, found: Vec<String>) {
        self.functions += found.len();
        self.lines.extend(
            found
                .into_iter()
                .map(|failure| format!("  text: {failure}")),
        );
    }

    /// The report as one message, or `None` when nothing was found.
    pub fn message(&self) -> Option<String> {
        (!self.lines.is_empty()).then(|| {
            format!(
                "{} MIR invariant violation(s) in {} function(s):\n{}",
                self.lines.len(),
                self.functions,
                self.lines.join("\n")
            )
        })
    }
}

/// The violations found across the program with every retain and release
/// in place: optional slots checked again, every absent value reaching a
/// place that is never absent, every argument lent through a
/// class field to a call that may release it, every argument containing the
/// place its call writes through the receiver, and every collection read at
/// element types it was not built with.
fn verify_program_after_rc(
    hooks: &DropHookReach<'_>,
    bodies: &[(String, crate::mir::Body)],
) -> Vec<(String, super::VerificationViolation)> {
    let mut violations = super::verify_optional_slots(bodies, String::clone);
    violations.extend(super::verify_absent_values(bodies, String::clone));
    violations.extend(super::verify_lent_arguments(bodies, String::clone, hooks));
    violations.extend(super::verify_containment(bodies, String::clone, hooks));
    violations.extend(super::verify_collection_types(bodies, String::clone));
    violations
}

/// What the verifiers' own rules find of the calls each of `bodies` makes,
/// over the program with every retain and release in place.
fn credited_calls_after_rc(
    hooks: &DropHookReach<'_>,
    bodies: &[(String, crate::mir::Body)],
) -> Vec<super::CreditedCalls> {
    let harmless = super::HarmlessCallees::of(bodies, String::clone, hooks);
    let overwrites = ReceiverOverwrites::of(bodies, String::clone, &harmless, hooks);
    bodies
        .iter()
        .map(|(_, body)| overwrites.credited_calls(body, &harmless))
        .collect()
}

/// Run every verification pass over every body and gather what they find
/// into one report.
///
/// `program_violations` are the findings of checks run across bodies, each
/// already naming the function it was found in. `facts` are those of
/// `bodies`, in order; a body whose ownership facts no longer hold at its
/// generation is a fault of the compiler, reported as [`StaleFact`].
/// `instantiations` are the generic class instantiations the type checker
/// decided ownership over, every one the program's bodies build, which the
/// checks rebuild whether a trait or an extended class is a resource from;
/// `slot_bodies` names the bodies filling each vtable slot.
pub fn verify_program(
    definitions: &TypeDefinitions,
    (instantiations, slot_bodies): (&Instantiations, &super::SlotBodies),
    bodies: &[(String, crate::mir::Body)],
    facts: &ProgramFacts,
    program_violations: Vec<(Symbol, super::VerificationViolation)>,
) -> Result<ProgramReport, StaleFact> {
    let shared_collection_methods = shared_collection_methods(definitions);
    let intrinsic_backed = collection_methods_backed_by_intrinsics(definitions);
    let mut functions_with_violations = program_violations
        .iter()
        .map(|(symbol, _)| symbol)
        .collect::<HashSet<_>>()
        .len();
    let mut all_violations: Vec<String> = program_violations
        .into_iter()
        .map(|(symbol, v)| format!("  fn {}: {}", symbol, v))
        .collect();
    let resources = ResourceTypes::of(definitions, instantiations);
    let hooks = DropHookReach::new(definitions, &resources);
    let after_rc = cross_body_violations(
        (definitions, &resources, &hooks),
        (instantiations, slot_bodies),
        bodies,
    );
    functions_with_violations += after_rc
        .iter()
        .map(|(name, _)| name)
        .collect::<HashSet<_>>()
        .len();
    all_violations.extend(
        after_rc
            .into_iter()
            .map(|(name, v)| format!("  fn {}: {}", name, v)),
    );
    let credited_calls = credited_calls_after_rc(&hooks, bodies);
    let layout = VtableLayout::of(definitions);
    let equality_parameters = super::EqualityParameters::of(definitions);
    for (((name, body), credited), facts) in bodies.iter().zip(&credited_calls).zip(facts.iter()) {
        let ownership = facts.current_ownership(body)?;
        let mut violations =
            super::verify_body_with_credited_calls(body, ownership, Some(credited));
        violations.extend(super::verify_collection_element_ownership(
            body,
            &shared_collection_methods,
            &intrinsic_backed,
        ));
        violations.extend(super::verify_optional_representation(body, definitions));
        violations.extend(super::verify_value_representation(body, definitions));
        violations.extend(class_comparison_violations(
            body,
            definitions,
            (&equality_parameters, &layout),
        ));
        violations.extend(super::verify_value_arguments(body));
        violations.extend(super::verify_departed_locals(body));
        violations.extend(super::verify_resource_transfers(body, ownership, &hooks));
        violations.extend(super::verify_owned_copies(body));
        violations.extend(super::verify_retained_copies(body));
        violations.extend(super::verify_resource_retains(body));
        violations.extend(super::verify_member_stores(body));
        violations.extend(super::verify_lent_entries(body));
        // TODO: this check runs only under --verify-mir; a normal build does
        // not check that in-place writes land on unshared collections.
        violations.extend(super::verify_unshared_writes(body, ownership));
        violations.extend(super::verify_walked_places(body));
        if !violations.is_empty() {
            functions_with_violations += 1;
        }
        all_violations.extend(violations.iter().map(|v| format!("  fn {name}: {v}")));
    }
    Ok(ProgramReport {
        lines: all_violations,
        functions: functions_with_violations,
    })
}

/// The findings of the checks run across `bodies` after reference counting:
/// those of [`verify_program_after_rc`], every call through a value, and
/// every resource live across a call that may end the process.
fn cross_body_violations(
    (definitions, resources, hooks): (&TypeDefinitions, &ResourceTypes, &DropHookReach<'_>),
    (instantiations, slot_bodies): (&Instantiations, &super::SlotBodies),
    bodies: &[(String, crate::mir::Body)],
) -> Vec<(String, VerificationViolation)> {
    let mut after_rc = verify_program_after_rc(hooks, bodies);
    after_rc.extend(super::verify_value_calls(
        bodies,
        definitions,
        (instantiations, slot_bodies),
    ));
    after_rc.extend(super::verify_exit_live_resources(
        bodies,
        String::clone,
        resources,
    ));
    after_rc
}

/// Every runtime class comparison in `body` reading places it cannot read
/// a class word from, and every call of an `equals` that may read its
/// argument as a class it is not, which no such comparison guards.
fn class_comparison_violations(
    body: &crate::mir::Body,
    definitions: &TypeDefinitions,
    (parameters, layout): (&super::EqualityParameters, &VtableLayout),
) -> Vec<VerificationViolation> {
    let mut found = super::verify_same_class(body, definitions);
    found.extend(super::verify_class_equality_checks(
        body, parameters, layout,
    ));
    found
}

/// Run every verifier that reads the bodies a backend receives over
/// `bodies`, and gather what they find into one report.
///
/// These checks hold of a body whatever spelling the element and closure ABI
/// gave its runtime calls, so they run after it: the accesses emitted without
/// a bounds check, the device operations emitted without an overflow check,
/// the readback fences, the release of every device buffer,
/// the buffers each launch captures, the names a pattern binds, the places
/// each call takes `out`, the collections a loop leaves unchanged, and the
/// operands each closure is built from against the captures its body reads.
/// Every other verifier reads the body as lowered, in [`verify_program`]. `lowered` is each body before the ABI
/// passes ran, in the same order, when they did: each body is then checked to
/// differ from it only by the ABI's own expansions. `instantiations` are
/// the generic class instantiations the type checker decided ownership over,
/// which whether a type is a resource is rebuilt from.
pub fn verify_backend_bodies(
    (definitions, instantiations): (&TypeDefinitions, &Instantiations),
    bodies: &[(String, crate::mir::Body)],
    facts: &ProgramFacts,
    lowered: Option<&[(String, crate::mir::Body)]>,
) -> Result<ProgramReport, StaleFact> {
    let resources = ResourceTypes::of(definitions, instantiations);
    let credited_calls =
        credited_calls_after_rc(&DropHookReach::new(definitions, &resources), bodies);
    let mut found = super::verify_closure_captures(bodies);
    found.extend(super::verify_lent_captures(bodies));
    found.extend(super::verify_lent_results(bodies));
    for (index, (((name, body), credited), facts)) in bodies
        .iter()
        .zip(&credited_calls)
        .zip(facts.iter())
        .enumerate()
    {
        let ownership = facts.current_ownership(body)?;
        let mut violations = super::verify_in_bounds(body);
        violations.extend(super::verify_kernel_fitting(body));
        violations.extend(super::verify_cross_residency_readback(body));
        violations.extend(super::verify_device_releases(body));
        violations.extend(super::verify_launch_aliasing(body));
        violations.extend(super::verify_bound_names(body));
        violations.extend(super::verify_function_projections(body));
        violations.extend(super::verify_out_places(body, &resources));
        violations.extend(super::verify_stable_collections(
            body,
            ownership,
            Some(&credited.harmless),
        ));
        if let Some((_, before)) = lowered.and_then(|lowered| lowered.get(index)) {
            violations.extend(super::verify_abi_translation(before, body));
        }
        found.extend(violations.into_iter().map(|v| (name.clone(), v)));
    }
    Ok(ProgramReport::of(found))
}

/// The shared body of every method a built-in collection is compiled with:
/// the symbols [`super::verify_collection_element_ownership`] holds to its
/// rule, spelled from the declarations rather than recognised by reading a
/// call's name.
fn shared_collection_methods(definitions: &TypeDefinitions) -> HashSet<Symbol> {
    builtin_collection_classes(definitions)
        .flat_map(|(class_name, _)| {
            crate::mir::lowering::dispatch_symbols::methods_compiled_under(definitions, class_name)
                .map(move |method_name| Symbol::method(class_name, &[], method_name, &[]))
        })
        .collect()
}

/// The shared collection method symbols whose bodies settle element
/// ownership by calling the runtime.
///
/// Those bodies do it through the runtime rather than by any RC operation MIR
/// can see, so the shared generic one is correct at every element type and
/// [`super::verify_collection_element_ownership`] exempts them. Every
/// other method needs the concrete element type instead —
/// [`crate::mir::lowering::method_dispatch::is_settled_by_the_runtime`] is the one
/// definition dispatch and this exemption share, and
/// [`crate::type_checker::runtime_settled`] states the rule.
fn collection_methods_backed_by_intrinsics(definitions: &TypeDefinitions) -> HashSet<Symbol> {
    builtin_collection_classes(definitions)
        .flat_map(|(class_name, class_def)| {
            class_def
                .methods
                .keys()
                .filter(|method_name| {
                    crate::mir::lowering::method_dispatch::is_settled_by_the_runtime(
                        class_def,
                        method_name,
                    )
                })
                .map(move |method_name| Symbol::method(class_name, &[], method_name, &[]))
        })
        .collect()
}

/// Every built-in collection the program's type table declares as a class.
fn builtin_collection_classes(
    definitions: &TypeDefinitions,
) -> impl Iterator<Item = (&str, &ClassDefinition)> {
    definitions
        .iter()
        .filter(|(class_name, _)| BuiltinCollectionKind::from_name(class_name).is_some())
        .filter_map(|(class_name, definition)| match definition {
            TypeDefinition::Class(class_def) => Some((class_name.as_str(), class_def)),
            TypeDefinition::Struct(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_)
            | TypeDefinition::Trait(_) => None,
        })
}
