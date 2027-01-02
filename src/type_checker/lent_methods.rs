// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A writing method called on a lent value of a type parameter, judged once
//! per type the body is compiled for.
//!
//! `fn go<T extends Agent>(a T) int: a.step()` writes its caller's value where
//! the type `T` stands for writes itself in `step`, and only reads it
//! elsewhere. So the body states the call as an obligation of `T`
//! ([`Obligation::LentMethod`]) on the rail every other requirement of a type
//! parameter is on ([`super::instantiation_requirements`]), and each site
//! binding `T` answers for the type it binds: `go(stone)` is accepted and
//! `go(robot)` refused, at the call (`MER_TYP_042`). A value held at a trait
//! may be any type implementing it, so binding `T` to the trait itself asks
//! about every one of them, as a parameter of the trait's type does.
//!
//! Which methods write is known only once every body's writes are settled
//! ([`super::body_writes::ReceiverWrites`]), after the rail has answered its
//! other obligations. So this one is stated by the walk of the bodies
//! ([`super::body_writes::LentWrites`]) and answered here, over the sites the
//! rail settled.
//!
//! A site binding the parameter to one of its own body's hands the obligation
//! on to that body's sites, and so does one binding it to a class whose
//! method writes only at some instances (`Box<U>`, writing where `U` does):
//! the refusal is at the outermost call, where the type is known.
//!
//! NOTE: only a call the source writes is judged. An operator running the
//! `equals` or `compare` of a class, and a container running them or `hash` on
//! its elements, is accepted whatever they write, at a type the body names as
//! at one a parameter stands for.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::body_writes::InstanceWrite;
use super::context::{resolve_method_source, MethodSource, OutInsertion};
use super::diagnostics::{shown_type_name, spelled};
use super::held_sources::SourceOverride;
use super::instantiation_requirements::{
    state_obligation, GenericBodyId, InstantiationRequirements, Obligation, Pin, PinningSite,
    SELF_PIN,
};
use super::TypeChecker;
use crate::ast::types::{Type, TypeKind};
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;

/// A type whose `method` writes its receiver may not stand for `parameter`:
/// the body calls it there on a value its caller lends it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LentMethod {
    pub(super) parameter: String,
    pub(super) method: String,
    /// Whether `method` is the method the body calls, on a value of the
    /// parameter itself, rather than one that call reaches inside the value.
    pub(super) is_called_itself: bool,
    /// The call as the body wrote it, shared by every body it is handed on to.
    pub(super) call: Rc<LentCall>,
}

/// A method call on a place in a parameter its function was lent.
#[derive(Debug)]
pub(crate) struct LentCall {
    /// The id of the call expression, which no two calls share.
    pub(super) id: usize,
    /// The function that makes the call.
    pub(super) function: String,
    /// The method the call names.
    pub(super) callee: String,
    /// The receiver as written.
    pub(super) place: String,
    /// The lent parameter the receiver is or lies in, with its type.
    pub(super) name: String,
    pub(super) declared: String,
    /// Whether the function declares the parameter itself, and not a lambda or
    /// a function inside it.
    pub(super) is_own: bool,
    /// Whether the function keeps the parameter, so that a resource passed
    /// for it is the function's own.
    pub(super) is_kept: bool,
    pub(super) span: Span,
    pub(super) source: Option<Rc<SourceOverride>>,
    pub(super) out_insertion: Option<OutInsertion>,
}

impl PartialEq for LentCall {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl LentMethod {
    /// The same obligation in the pinning body's own parameter, when the site
    /// binds the parameter to one of those.
    pub(super) fn delegated_through(&self, pins: &HashMap<String, Pin>) -> Option<Self> {
        match pins.get(&self.parameter)? {
            Pin::CallerParameter(own) => Some(Self {
                parameter: own.clone(),
                ..self.clone()
            }),
            Pin::Concrete(_) => None,
        }
    }
}

/// The lent methods among the obligations `body` states.
fn lent_methods_of<'r>(
    requirements: &'r InstantiationRequirements,
    body: &GenericBodyId,
) -> impl Iterator<Item = &'r LentMethod> {
    (requirements.get(body).into_iter().flatten()).filter_map(|obligation| {
        if let Obligation::LentMethod(lent) = obligation {
            Some(lent)
        } else {
            None
        }
    })
}

impl TypeChecker {
    /// States each obligation of `stated` against its body, hands it on to
    /// every body that leaves the type open, and reports each site binding a
    /// parameter to a type whose method writes.
    pub(crate) fn answer_lent_methods(&mut self, stated: Vec<(GenericBodyId, LentMethod)>) {
        let sites = std::mem::take(&mut self.settled_sites);
        if stated.is_empty() {
            return;
        }
        let mut requirements = std::mem::take(&mut self.instantiation_requirements);
        for (body, lent) in stated {
            let known = requirements.entry(body).or_default();
            state_obligation(known, Obligation::LentMethod(lent));
        }
        while self.hand_on_lent_methods(&mut requirements, &sites) {}
        let mut answered = HashSet::new();
        for site in &sites {
            for lent in lent_methods_of(&requirements, &site.callee) {
                let source = site.source.as_ref().map(|source| source.0.as_str());
                let key = (source, site.span.start, site.span.end, lent.call.id);
                if !answered.contains(&key) && self.answer_lent_method(lent, site) {
                    answered.insert(key);
                }
            }
        }
        self.instantiation_requirements = requirements;
    }

    /// Adds to `requirements` the lent methods each of `sites` hands on to
    /// the body it is written in; answers whether any was new. Each names a
    /// parameter, a method and a call the program writes, so they run out.
    fn hand_on_lent_methods(
        &self,
        requirements: &mut InstantiationRequirements,
        sites: &[PinningSite],
    ) -> bool {
        let mut handed: Vec<(&GenericBodyId, LentMethod)> = Vec::new();
        for site in sites {
            let Some(caller) = &site.caller else {
                continue;
            };
            for lent in lent_methods_of(requirements, &site.callee) {
                if self.runs_its_callee(site) {
                    let restated = self.handed_on_at(lent, site);
                    handed.extend(restated.into_iter().map(|lent| (caller, lent)));
                }
            }
        }
        handed.into_iter().fold(false, |grew, (caller, lent)| {
            let known = requirements.entry(caller.clone()).or_default();
            state_obligation(known, Obligation::LentMethod(lent)) | grew
        })
    }

    /// What `site` asks of its own body's parameters for `lent` to hold: that
    /// the parameter it passes on reads, or those an instance of a class it
    /// passes writes through do.
    fn handed_on_at(&self, lent: &LentMethod, site: &PinningSite) -> Vec<LentMethod> {
        let Some(Pin::Concrete(pinned)) = site.pins.get(&lent.parameter) else {
            return lent.delegated_through(&site.pins).into_iter().collect();
        };
        let InstanceWrite::OnParameters(calls) = self.stated_write_at(pinned, &lent.method) else {
            return Vec::new();
        };
        (calls.into_iter())
            .map(|call| LentMethod {
                parameter: call.parameter,
                method: call.method,
                is_called_itself: false,
                call: Rc::clone(&lent.call),
            })
            .collect()
    }

    /// Whether the body `site` pins is the one the program runs there: a
    /// method's site stands for its class's own body and for each above it,
    /// and only the one the class resolves the method to runs.
    fn runs_its_callee(&self, site: &PinningSite) -> bool {
        let Some(class) = &site.run_by else {
            return true;
        };
        let (declaring, method) = &site.callee;
        match resolve_method_source(self.type_definitions(), class, method) {
            Some(MethodSource::Declared { class, .. }) => class == declaring,
            Some(MethodSource::Default(default)) => default.trait_name == declaring,
            Some(MethodSource::AbstractOnly { .. }) => false,
            None => true,
        }
    }

    /// Reports `site` when it binds the parameter of `lent` to a type whose
    /// method writes its receiver; answers whether it did. A resource passed
    /// for a parameter the function keeps was handed over, so the function
    /// writes it as its own.
    pub(super) fn answer_lent_method(&mut self, lent: &LentMethod, site: &PinningSite) -> bool {
        let Some(Pin::Concrete(pinned)) = site.pins.get(&lent.parameter) else {
            return false;
        };
        let InstanceWrite::Stated { receiver, method } = self.stated_write_at(pinned, &lent.method)
        else {
            return false;
        };
        let is_handed_over = lent.call.is_kept && self.resource_types().holds(&receiver.kind);
        if is_handed_over || !self.runs_its_callee(site) {
            return false;
        }
        let message = self.lent_method_message(lent, site, (pinned, &receiver, &method));
        let call = &lent.call;
        let help = format!(
            "declare the parameter '{name}' {within} '{function}' 'out' ('{name} out {declared}') to write the caller's value, or use '{called}' at a type whose '{method}' only reads",
            name = call.name,
            within = if call.is_own { "of" } else { "in" },
            function = call.function,
            declared = call.declared,
            called = self.used_name(site),
        );
        let in_one_file = match (&call.source, &site.source) {
            (None, None) => true,
            (Some(body), Some(site)) => body.0 == site.0,
            (Some(_), None) | (None, Some(_)) => false,
        };
        // An edit and a note name places in the file the refusal is in.
        let repair = (call.out_insertion.as_ref())
            .filter(|_| in_one_file)
            .and_then(|insertion| self.out_repair(insertion));
        let called_here = in_one_file.then(|| {
            let note = format!("'{}' is called on '{}' here", call.callee, call.place);
            RelatedNote::at(note, call.span)
        });
        self.report_in_source(site.source.as_deref(), |this| {
            let (help, mut notes) = this.site_help_and_notes(site, help);
            notes.extend(called_here);
            this.report_error_with_related(
                DiagnosticCode::TypImmutabilityViolation,
                message,
                site.span,
                Some(help),
                notes,
                repair,
            );
        });
        true
    }

    /// The refusal of `site`, which binds the parameter of `lent` to
    /// `pinned`: a value of `receiver`, `pinned` or one it holds, is written
    /// by its `method`.
    fn lent_method_message(
        &self,
        lent: &LentMethod,
        site: &PinningSite,
        (pinned, receiver, method): (&Type, &Type, &str),
    ) -> String {
        let call = &lent.call;
        let owner = self.method_owner(receiver).unwrap_or_default();
        let is_own = self.receiver_writes.states_itself(&owner, method);
        let writer = format!("{}.{method}", spelled(receiver));
        let is_called = is_own && lent.is_called_itself && pinned.kind == receiver.kind;
        let (called, through) = if is_called {
            (writer, String::new())
        } else if is_own {
            (call.callee.clone(), format!(" through '{writer}'"))
        } else {
            let through = format!(
                " in a type implementing or extending '{}'",
                spelled(receiver)
            );
            (call.callee.clone(), through)
        };
        let instance = self.instantiated_name(site);
        let makes = if site.callee.1 == call.function {
            format!("'{instance}' calls '{called}', which")
        } else {
            format!(
                "'{instance}' reaches '{}', whose call of '{called}'",
                call.function
            )
        };
        let (place, name) = (&call.place, &call.name);
        let what = if place == name {
            "a parameter its caller lends".to_string()
        } else {
            format!("a place in '{name}', a parameter its caller lends")
        };
        format!(
            "{makes} writes '{place}'{through}, {what}: only a parameter declared 'out' is written for the caller"
        )
    }

    /// The function `site` uses as its use spells it: a constructor goes by
    /// its class.
    fn used_name<'s>(&self, site: &'s PinningSite) -> &'s str {
        let (owner, function) = &site.callee;
        if function == "init" && self.type_definitions().contains_key(owner) {
            shown_type_name(owner)
        } else {
            function
        }
    }

    /// The body `site` pins as its instance is spelled: `go<Robot>`,
    /// `Runner<Robot>.go` for a method of a generic class, or `Leg.twice` for
    /// a trait's default, compiled for the class that runs it.
    fn instantiated_name(&self, site: &PinningSite) -> String {
        let (owner, function) = &site.callee;
        let bound = |parameter: &String| match site.pins.get(parameter)? {
            Pin::Concrete(pinned) => Some(spelled(pinned)),
            Pin::CallerParameter(own) => Some(own.clone()),
        };
        let arguments = |parameters: &[String]| {
            let bound: Vec<String> = parameters.iter().filter_map(bound).collect();
            if bound.is_empty() {
                String::new()
            } else {
                format!("<{}>", bound.join(", "))
            }
        };
        let own = arguments(self.type_parameters_of(&site.callee));
        if !self.type_definitions().contains_key(owner) {
            return format!("{function}{own}");
        }
        if let Some(Pin::Concrete(running)) = site.pins.get(SELF_PIN) {
            return format!("{}.{function}{own}", spelled(running));
        }
        let declared: Vec<String> = (self.generics_of(owner).iter())
            .map(|generic| generic.name.clone())
            .collect();
        let shown = shown_type_name(owner);
        format!("{shown}{}.{function}{own}", arguments(&declared))
    }
}

/// Whether a value of `ty` is, or holds, one of a type parameter: what a
/// method called on it does is then a question of the type it stands for.
pub(super) fn spells_a_parameter(ty: &Type) -> bool {
    super::instantiation_requirements::spells_a_type(&ty.kind, &|kind| {
        matches!(kind, TypeKind::Generic(..))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::factory::make_type;

    fn called(parameter: &str, id: usize) -> LentMethod {
        LentMethod {
            parameter: parameter.to_string(),
            method: "step".to_string(),
            is_called_itself: true,
            call: Rc::new(LentCall {
                id,
                function: "go".to_string(),
                callee: "step".to_string(),
                place: "a".to_string(),
                name: "a".to_string(),
                declared: "T".to_string(),
                is_own: true,
                is_kept: false,
                span: Span::new(0, 0),
                source: None,
                out_insertion: None,
            }),
        }
    }

    #[test]
    fn a_site_binding_the_parameter_to_its_own_hands_the_call_on() {
        let pins = HashMap::from([("T".to_string(), Pin::CallerParameter("U".to_string()))]);
        assert_eq!(
            called("T", 1).delegated_through(&pins),
            Some(called("U", 1))
        );
    }

    #[test]
    fn a_site_binding_the_parameter_to_a_type_or_not_at_all_hands_nothing_on() {
        let pins = HashMap::from([("T".to_string(), Pin::Concrete(make_type(TypeKind::Int)))]);
        assert_eq!(called("T", 1).delegated_through(&pins), None);
        assert_eq!(called("V", 1).delegated_through(&pins), None);
    }

    #[test]
    fn two_calls_of_one_method_on_one_parameter_are_two_obligations() {
        let mut stated = Vec::new();
        for id in [1, 2, 1] {
            state_obligation(&mut stated, Obligation::LentMethod(called("T", id)));
        }
        assert_eq!(stated.len(), 2);
    }
}
