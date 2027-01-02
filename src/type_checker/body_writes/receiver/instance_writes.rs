// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which instances of a generic class a method writes its receiver at.
//!
//! `fn poke() int: self.item.step()` in `class Box<T extends Agent>` writes
//! the box where the type `T` stands for writes itself in `step`, and only
//! reads it elsewhere. The write is kept as the parameter's call it depends
//! on ([`ParameterWrite`]), and answered for a receiver whose type says what
//! the parameter stands for ([`InstanceWrite`]): a type that is a parameter
//! of the body asking leaves the answer to the sites that bind it.

use std::collections::HashMap;

use super::StatedWrites;
use crate::ast::types::{is_trait_self, Type, TypeKind};
use crate::type_checker::instantiation_limits::MAX_INSTANCE_TYPE_DEPTH;
use crate::type_checker::instantiation_requirements::{pins_of, SELF_PIN};
use crate::type_checker::TypeChecker;

/// A call of `method` on a value of the type parameter `parameter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParameterCall {
    pub(crate) parameter: String,
    /// The identity of each trait or class bounding the parameter.
    pub(super) bounds: Vec<String>,
    pub(crate) method: String,
}

/// A write a method makes of its receiver where the type a parameter stands
/// for writes itself in the method called on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParameterWrite {
    /// The class or trait whose parameter it is: the one declaring the body.
    pub(super) declaring: String,
    pub(super) call: ParameterCall,
    /// The field of the receiver the write lands in, when it names one.
    pub(super) field: Option<String>,
}

/// The conditional writes of every method, by a class and the method's name.
#[derive(Debug, Default)]
pub(super) struct ParameterWrites {
    methods: HashMap<String, HashMap<String, Vec<ParameterWrite>>>,
}

impl ParameterWrites {
    /// The conditional writes of `method` of `class`.
    pub(super) fn of(&self, class: &str, method: &str) -> &[ParameterWrite] {
        (self.methods.get(class))
            .and_then(|methods| methods.get(method))
            .map_or(&[], Vec::as_slice)
    }

    /// Adds `writes` to those of `method` of `class`; answers whether any was
    /// new.
    pub(super) fn add(
        &mut self,
        (class, method): (&str, &str),
        writes: Vec<ParameterWrite>,
    ) -> bool {
        if writes.is_empty() {
            return false;
        }
        let methods = self.methods.entry(class.to_string()).or_default();
        let known = methods.entry(method.to_string()).or_default();
        let before = known.len();
        for write in writes {
            if !known.contains(&write) {
                known.push(write);
            }
        }
        known.len() > before
    }
}

/// Whether a method called on a value of one type writes it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum InstanceWrite {
    /// No body the call may run states a write.
    Never,
    /// The body of `method` a value of `receiver` runs states one: the type
    /// and method asked about, or those of the value a parameter of that type
    /// stands for, which it writes through.
    Stated { receiver: Type, method: String },
    /// One does where any of these calls writes, each on a parameter of the
    /// body the type is spelled in.
    OnParameters(Vec<ParameterCall>),
}

impl StatedWrites {
    /// Whether a call of `method` on a value of `receiver` writes it, by what
    /// the bodies it may run state.
    pub(super) fn write_at(
        &self,
        checker: &TypeChecker,
        receiver: &Type,
        method: &str,
    ) -> InstanceWrite {
        self.write_within(checker, (receiver, method), 0)
    }

    /// [`Self::write_at`], `depth` instances inside the one asked about. An
    /// inherited parameter bound to an ever larger instance of its own class
    /// is refused as such where it is reached, so past the bound on nesting
    /// there is no write to find.
    fn write_within(
        &self,
        checker: &TypeChecker,
        (receiver, method): (&Type, &str),
        depth: usize,
    ) -> InstanceWrite {
        if let Some(call) = parameter_call(checker, receiver, method) {
            return InstanceWrite::OnParameters(vec![call]);
        }
        let Some(owner) = checker.method_owner(receiver) else {
            return InstanceWrite::Never;
        };
        if self.is_called_writing(&owner, method) {
            return InstanceWrite::Stated {
                receiver: receiver.clone(),
                method: method.to_string(),
            };
        }
        let conditional = self.called_by_parameter.of(&owner, method);
        if conditional.is_empty() || depth >= MAX_INSTANCE_TYPE_DEPTH {
            return InstanceWrite::Never;
        }
        let pins = checker.parameters_of_instance(receiver);
        let above = checker.declaring_types_above(&owner, &pins);
        let mut left = Vec::new();
        for write in conditional {
            let pins = if write.declaring == owner {
                Some(&pins)
            } else {
                pins_of(&above, &write.declaring)
            };
            let Some(pinned) = pins.and_then(|pins| pins.get(&write.call.parameter)) else {
                continue;
            };
            let asked = (pinned, write.call.method.as_str());
            match self.write_within(checker, asked, depth + 1) {
                InstanceWrite::Never => {}
                stated @ InstanceWrite::Stated { .. } => return stated,
                InstanceWrite::OnParameters(calls) => {
                    for call in calls {
                        if !left.contains(&call) {
                            left.push(call);
                        }
                    }
                }
            }
        }
        if left.is_empty() {
            InstanceWrite::Never
        } else {
            InstanceWrite::OnParameters(left)
        }
    }
}

/// The call of `method` on a value of `receiver` as one on a type parameter,
/// when `receiver` is one: spelled as a parameter, or by a bare name no type
/// of the program goes by.
fn parameter_call(checker: &TypeChecker, receiver: &Type, method: &str) -> Option<ParameterCall> {
    let (parameter, bounds) = if is_trait_self(&receiver.kind) {
        (SELF_PIN, None)
    } else if let TypeKind::Generic(name, bounds) = &receiver.kind {
        (name.as_str(), Some(bounds))
    } else if let TypeKind::Custom(name, None) = &receiver.kind {
        let is_type = checker.type_definitions().contains_key(name);
        (!is_type).then_some((name.as_str(), None))?
    } else {
        return None;
    };
    let bounds = (bounds.into_iter().flat_map(|bounds| bounds.iter()))
        .filter_map(|bound| checker.method_owner(&bound.ty))
        .collect();
    Some(ParameterCall {
        parameter: parameter.to_string(),
        bounds,
        method: method.to_string(),
    })
}

impl TypeChecker {
    /// Whether a call of `method` on a value of `receiver` writes it, by what
    /// the bodies it may run state at the instance `receiver` names.
    pub(crate) fn stated_write_at(&self, receiver: &Type, method: &str) -> InstanceWrite {
        (self.receiver_writes.stated).write_at(self, receiver, method)
    }

    /// What the type arguments of `instance` bind the parameters of its class
    /// to. A class named without arguments inside its own body is that body's
    /// own instance, so each parameter stands for itself.
    fn parameters_of_instance(&self, instance: &Type) -> HashMap<String, Type> {
        let TypeKind::Custom(name, arguments) = &instance.kind else {
            return HashMap::new();
        };
        if arguments.is_some() {
            return self.instance_substitution(name, arguments.as_deref());
        }
        (self.generics_of(name).iter())
            .map(|generic| {
                let own =
                    TypeKind::Generic(generic.name.clone(), crate::ast::bounds::Bounds::none());
                (generic.name.clone(), Type::new(own, instance.span))
            })
            .collect()
    }
}
