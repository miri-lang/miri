// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Type checking context for managing scopes and type information.
//!
//! This module provides the [`Context`] struct which maintains the type checking
//! state during AST traversal, including:
//!
//! - **Symbol scopes**: Stack of variable/function bindings with visibility
//! - **Type definitions**: Struct, enum, class, trait, and alias definitions
//! - **Type hierarchy**: Inheritance and interface relationships
//! - **Linear type tracking**: Consumption state for move semantics
//!
//! # Scope Management
//!
//! The context uses a stack-based scope system where:
//! - `enter_scope()` pushes a new scope for blocks, functions, etc.
//! - `exit_scope()` pops the current scope; the checker refuses a linear
//!   variable left unconsumed before it ends a block's scope
//! - Variables are looked up from innermost to outermost scope
//!
//! # Type Definitions
//!
//! Supported type definition kinds:
//! - [`StructDefinition`]: Named product types with fields
//! - [`EnumDefinition`]: Sum types with variants
//! - [`ClassDefinition`]: OOP classes with methods and inheritance
//! - [`TraitDefinition`]: Interface contracts
//! - [`AliasDefinition`]: Type aliases with optional generics
//! - [`GenericDefinition`]: Generic type parameters with constraints

use crate::ast::statement::BindingResidency;
use crate::ast::{literal::Literal, types::*, Expression, MemberVisibility};
use crate::error::syntax::Span;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::escape_analysis::{EscapeSummary, FunctionId, HeldFunctions};

/// Represents information about a symbol (variable, function, etc.) in the scope.
#[derive(Debug, Clone)]
pub struct SymbolInfo {
    pub ty: Type,
    pub mutable: bool,
    pub is_constant: bool,
    pub visibility: MemberVisibility,
    pub module: String,
    /// Tracks if a linear resource has been consumed/moved.
    pub consumed: bool,
    /// Optional known compile-time literal value for constants or simple variables
    pub value: Option<Literal>,
    /// The array or tuple literal an immutable binding holds when every
    /// element of it is known at compile time, each element written as its
    /// value, so the literal reads the same wherever it is lowered. A read of
    /// a module-level binding builds it there, as the literal would be.
    ///
    /// Every read of the binding copies this record, so the copies share the
    /// literal: a read costs the same however many elements the literal has.
    pub aggregate_value: Option<Rc<Expression>>,
    /// When this symbol is an import alias (e.g. `use m.{add as plus}`), the
    /// original symbol name (`"add"`) so MIR lowering can emit the right call target.
    pub original_name: Option<String>,
    pub is_intrinsic: bool,
    /// True if this symbol is a function declared with the `runtime` keyword,
    /// whose body the runtime library exports under its C name.
    pub is_runtime: bool,
    /// Where the binding's value lives (host / device). Set from the AST
    /// `VariableDeclaration::residency` for local variables; defaults to
    /// [`BindingResidency::Host`] for every other symbol kind.
    pub residency: BindingResidency,
    /// True if this symbol represents a `gpu fn` (GPU kernel function).
    pub is_gpu_fn: bool,
    /// True if this symbol is a parameter of the function or the lambda
    /// being checked. A gpu-resident parameter aliases its caller's buffer,
    /// which a local `gpu var` never does.
    pub is_parameter: bool,
    /// Byte offset of the `let` keyword that introduced this binding.
    ///
    /// Set only for an immutable local declared alone in its statement, which
    /// is exactly the case where rewriting that keyword as `var` affects this
    /// binding and no other. A statement binding several names shares one
    /// keyword, so none of its bindings record an offset.
    pub declaration_keyword_start: Option<usize>,
    /// True if this symbol was declared at module scope (public API).
    ///
    /// Used to determine repair safety: a module-scope binding is an API surface
    /// that other functions and modules observe, so changing it from `let` to `var`
    /// is api-changing and requires human approval.
    pub module_scope: bool,
    /// For a local binding written without a type, the id of the initializer
    /// its type was inferred from. A later store that binds an argument the
    /// initializer left open refines the binding through it.
    pub inferred_from: Option<usize>,
    /// Whether this is a `const` or `let` declared without a type and bound
    /// to a number written in the source, so beside another number it takes
    /// that number's type, as the literal it was written as would.
    pub untyped_constant: bool,
    /// The loop this symbol is a variable of, when a loop binds it.
    pub loop_variable: Option<LoopVariable>,
    /// What the place a payload slot (`cur` in `Some(var cur)`) names lies
    /// in: a write through the slot writes that root.
    pub slot_root: Option<SlotRoot>,
    /// Where a local binding is declared: the name a `let`, `var` or loop
    /// writes, or the pattern a match arm binds it in. `None` for any other
    /// symbol, and for a binding the compiler wrote with no source text.
    pub declared_at: Option<Span>,
    /// Where the function this symbol names is declared, which identifies it
    /// ([`super::DeclaredFunction`]). `None` for every other symbol: a local,
    /// a parameter or a pattern's binding may hold a function value, and
    /// declares no function whatever its name is.
    pub declares_function: Option<FunctionSite>,
    /// The id of the lambda literal a `let` of a body binds
    /// ([`VariableDeclaration::let_bound_lambda`]), the one function the
    /// binding ever holds. Device code calls it as it calls a function a body
    /// declares. `None` for every other symbol.
    ///
    /// [`VariableDeclaration::let_bound_lambda`]: crate::ast::statement::VariableDeclaration::let_bound_lambda
    pub bound_lambda: Option<usize>,
    /// Where this parameter is declared `out`, when that is an edit of its
    /// own ([`OutInsertion`]). `None` for a parameter already `out`, and for
    /// every other symbol.
    pub out_insertion: Option<OutInsertion>,
    /// Which parameter of a function this is ([`ParameterSlot`]). `None` for
    /// a lambda's, and for every other symbol.
    pub parameter_slot: Option<ParameterSlot>,
}

/// The place of a parameter in its function's escape summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterSlot {
    /// The function declaring the parameter.
    pub function: Rc<FunctionId>,
    /// Its position, counted as the summary counts: a method's receiver is 0.
    pub index: usize,
}

/// Where the declaration of a lent parameter takes the word `out`.
///
/// Recorded only where the function's own declaration can decide its type: a
/// method a base class or a trait declares too agrees with that one on
/// `out`, and a lambda with the slot it is stored in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutInsertion {
    /// The offset right after the parameter's name.
    pub at: usize,
    /// Whether another file may call the function, so its calls change too.
    pub is_public: bool,
    /// The method's name, for a method of a class: one a class extending that
    /// class overrides has to agree with the override as well.
    pub method: Option<Rc<str>>,
}

/// Where a function is declared within its module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionSite {
    /// At the top level of the module, or as a `runtime` or `intrinsic`
    /// declaration.
    TopLevel,
    /// In a body, by the statement with this id, which tells it apart from
    /// every other function of its name.
    Body(usize),
}

/// The root a payload slot's place lies in, beyond the slot itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotRoot {
    /// A place reached from a method's receiver, matched by the expression
    /// with this id, against which the place is recorded
    /// ([`crate::type_checker::loop_places::LoopPlaces::record_slot_place`]).
    Receiver(usize),
    /// A place reached from a `var` or an `out` parameter, matched by the
    /// expression with this id, against which the place is recorded.
    Binding(usize),
    /// A place inside the element a `for` loop's binding names: the slot is
    /// a part of that loop variable
    /// ([`crate::type_checker::loop_places::LoopPlaces::record_slot`]).
    Loop(ForVariable),
}

/// The binding an identifier read names, as name resolution found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadBinding {
    /// A parameter of a function or a lambda, which holds the argument its
    /// caller hands it. An `out` parameter holds what its body writes into
    /// it, and is [`ReadBinding::Local`].
    Argument,
    /// A `let` binding one name alone in its statement, by where that
    /// statement starts in its source.
    Let(usize),
    /// Any other binding declared inside a body: a `var`, an `out`
    /// parameter, a loop or match binding, a nested function.
    Local,
    /// A declaration made at module scope: a function, a constant, a
    /// module-level binding.
    Module,
}

/// One variable of a `for` statement: the statement's id and the variable's
/// position among those the statement declares, so `v` in `for k, v in m`
/// is at position 1.
///
/// A name a destructured variable binds, `a` in `for (a, b) in pairs`, is a
/// part of that variable: it carries the variable's statement and position,
/// and `part` names the part it is, whose place the loop's places record
/// ([`crate::type_checker::loop_places::LoopPlaces::resolve`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ForVariable {
    pub statement: usize,
    pub position: usize,
    /// The id of the expression a part reads its element through, `(a, b).0`
    /// for `a`; `None` for the variable itself.
    pub part: Option<usize>,
}

/// The loop a binding is a variable of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopVariable {
    /// A variable of a `for` statement.
    For(ForVariable),
    /// A variable of a `forall` or `gpu frame` pass, which hands out the
    /// pass's position.
    Pass,
}

/// A body run once for each index of its pass. It is no loop: a `return`
/// ends the pass for that index, and a `break` or `continue` has nothing to
/// act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassBody {
    /// The body of a `forall`, on the host or the device.
    Forall,
    /// The body of a `gpu frame` written with its own range.
    GpuFrame,
}

impl PassBody {
    /// The keyword the pass is written with.
    pub fn keyword(self) -> &'static str {
        match self {
            PassBody::Forall => "forall",
            PassBody::GpuFrame => "gpu frame",
        }
    }
}

/// A pass body being checked, and what stood around it where it opened.
struct OpenPassBody {
    pass: PassBody,
    /// The depth of `Context::return_types`. A function or closure written
    /// inside the body pushes its own return type, so a statement belongs to
    /// the pass only while the depth is still this one.
    return_depth: usize,
    /// The loops around the pass, which a statement in its body is not in.
    outer_loop_depth: usize,
}

impl SymbolInfo {
    /// Whether this is a parameter the caller lends: a function's or a
    /// lambda's, declared without `out`.
    pub fn is_lent_parameter(&self) -> bool {
        self.is_parameter && !self.mutable
    }

    pub fn new(
        ty: Type,
        mutable: bool,
        is_constant: bool,
        visibility: MemberVisibility,
        module: String,
        value: Option<Literal>,
    ) -> Self {
        Self {
            ty,
            mutable,
            is_constant,
            visibility,
            module,
            consumed: false,
            value,
            aggregate_value: None,
            original_name: None,
            is_intrinsic: false,
            is_runtime: false,
            residency: BindingResidency::Host,
            is_gpu_fn: false,
            is_parameter: false,
            declaration_keyword_start: None,
            module_scope: false,
            inferred_from: None,
            untyped_constant: false,
            loop_variable: None,
            slot_root: None,
            declared_at: None,
            declares_function: None,
            bound_lambda: None,
            out_insertion: None,
            parameter_slot: None,
        }
    }

    /// The function of type `ty` declared at `site` in `module`.
    pub fn new_function(
        ty: Type,
        visibility: MemberVisibility,
        module: String,
        site: FunctionSite,
    ) -> Self {
        Self {
            declares_function: Some(site),
            ..Self::new(ty, false, false, visibility, module, None)
        }
    }

    /// Whether this is a binding holding a function value, rather than a
    /// function's own declaration.
    pub fn holds_function_value(&self) -> bool {
        self.declares_function.is_none() && matches!(self.ty.kind, TypeKind::Function(_))
    }

    /// The `for` loop variable whose place a write through this binding
    /// lands in: an immutable loop variable or a part of one, or a payload
    /// slot bound over a place inside one's element.
    pub fn loop_place_variable(&self) -> Option<ForVariable> {
        match (self.loop_variable, self.mutable, self.slot_root) {
            (Some(LoopVariable::For(variable)), false, _)
            | (_, _, Some(SlotRoot::Loop(variable))) => Some(variable),
            (
                Some(LoopVariable::For(_) | LoopVariable::Pass) | None,
                _,
                Some(SlotRoot::Receiver(_) | SlotRoot::Binding(_)) | None,
            ) => None,
        }
    }

    /// Whether this binding is a payload slot naming a place reached from a
    /// method's receiver.
    pub fn is_receiver_slot(&self) -> bool {
        matches!(self.slot_root, Some(SlotRoot::Receiver(_)))
    }

    /// The id of the matched expression the place of this binding, a
    /// payload slot over a place reached from a `var`, an `out` parameter
    /// or the receiver, is recorded against.
    pub fn slot_subject(&self) -> Option<usize> {
        match self.slot_root? {
            SlotRoot::Receiver(subject) | SlotRoot::Binding(subject) => Some(subject),
            SlotRoot::Loop(_) => None,
        }
    }

    /// A private function declared with the `runtime` keyword in `module`.
    pub fn new_runtime(ty: Type, module: String) -> Self {
        Self {
            is_runtime: true,
            ..Self::new_function(
                ty,
                MemberVisibility::Private,
                module,
                FunctionSite::TopLevel,
            )
        }
    }

    pub fn new_intrinsic(ty: Type, visibility: MemberVisibility, module: String) -> Self {
        Self {
            is_intrinsic: true,
            ..Self::new_function(ty, visibility, module, FunctionSite::TopLevel)
        }
    }
}

/// Represents relationships between types (inheritance, interfaces, mixins).
#[derive(Debug, Clone, Default)]
pub struct TypeRelation {
    pub extends: Option<String>,
    pub implements: Vec<String>,
    pub includes: Vec<String>,
}

/// Definition of a struct type.
#[derive(Debug, Clone)]
pub struct StructDefinition {
    pub fields: Vec<(String, Type, MemberVisibility)>,
    pub generics: Option<Vec<GenericDefinition>>,
    pub module: String,
}

/// Definition of an enum type.
#[derive(Debug, Clone)]
pub struct EnumDefinition {
    // Use BTreeMap for deterministic variant order (crucial for discriminants)
    pub variants: BTreeMap<String, Vec<Type>>,
    /// The variant names in the order the declaration writes them, each once.
    /// A variant's index here is its position, the number `as` converts a
    /// value of an enum without payloads to and from; the discriminant a
    /// value carries is its index in `variants` instead.
    pub declared_order: Vec<String>,
    pub generics: Option<Vec<GenericDefinition>>,
    pub methods: BTreeMap<String, MethodInfo>,
    /// The module that defines this enum (used for transitive-import filtering).
    pub module: String,
    /// Whether expressions of this enum type must be used (not silently discarded).
    pub must_use: bool,
    /// Whether the variant set may grow. Matches outside `module` must carry a
    /// `default` arm so a later variant does not break them.
    pub non_exhaustive: bool,
}

impl EnumDefinition {
    /// Whether `variant` is declared with a payload that did not resolve: a
    /// type of it was refused, or the variant is declared twice. That was
    /// reported at the declaration, and no value or pattern of the variant can
    /// be checked against it.
    pub(crate) fn has_unresolved_payload(&self, variant: &str) -> bool {
        (self.variants.get(variant))
            .is_some_and(|payload| payload.iter().any(|ty| ty.kind == TypeKind::Error))
    }

    /// Whether the enum declares variants and none of them carries a
    /// payload, so a value of it is no more than its variant's position.
    pub(crate) fn is_fieldless(&self) -> bool {
        !self.variants.is_empty() && self.variants.values().all(Vec::is_empty)
    }

    /// The discriminant a value built as `variant` carries: its index among
    /// the variants sorted by name. `None` for a variant the enum does not
    /// declare.
    pub(crate) fn discriminant_of(&self, variant: &str) -> Option<usize> {
        self.variants.keys().position(|name| name == variant)
    }

    /// The discriminant of each variant, by position: entry `p` is the
    /// discriminant of the variant declared at position `p`.
    pub(crate) fn discriminants_by_position(&self) -> Vec<usize> {
        let sorted: Vec<&String> = self.variants.keys().collect();
        (self.declared_order.iter())
            .filter_map(|name| sorted.binary_search(&name).ok())
            .collect()
    }
}

/// Definition of a generic type parameter.
#[derive(Debug, Clone)]
pub struct GenericDefinition {
    pub name: String,
    /// The bounds the parameter declares, in the order they are written.
    pub bounds: crate::ast::bounds::Bounds,
}

impl GenericDefinition {
    /// The parameter `name` with no bound.
    pub fn unbounded(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            bounds: crate::ast::bounds::Bounds::none(),
        }
    }
}

/// Definition of a type alias (possibly generic).
#[derive(Debug, Clone)]
pub struct AliasDefinition {
    /// The template type with generic placeholders (e.g., T? for Optional<T>)
    pub template: Type,
    /// Generic parameters for this alias (e.g., [T] for Optional<T>)
    pub generics: Option<Vec<GenericDefinition>>,
}

/// Information about a class field.
#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub ty: Type,
    pub mutable: bool,
    pub visibility: MemberVisibility,
    /// The value the field starts at when a constructor call does not set it
    /// (`var v = 7`), evaluated afresh at every construction. A field without
    /// one is set by the constructor, or is an optional and starts absent.
    pub initializer: Option<Box<Expression>>,
}

/// Information about a method.
#[derive(Debug, Clone)]
pub struct MethodInfo {
    /// The type parameters the method declares itself (`fn m<T>`), in
    /// declaration order; empty for a method that declares none. Its owner's
    /// parameters are not among them.
    pub generics: Vec<GenericDefinition>,
    pub params: Vec<(String, Type)>,
    /// Parallel to `params`: `true` when the parameter was declared `out`.
    /// An empty `Vec` means "no out params" — read via [`MethodInfo::is_param_out`]
    /// so that legacy construction sites that leave this empty stay safe.
    pub is_out_flags: Vec<bool>,
    /// Parallel to `params`: the guard each parameter declares, read by a
    /// call that checks a constant argument against it. Read through
    /// [`MethodInfo::param_guard`], so a site that leaves it empty declares
    /// no guards.
    pub guards: Vec<Option<Box<Expression>>>,
    pub return_type: Type,
    pub visibility: MemberVisibility,
    pub is_constructor: bool,
    /// Whether this method is abstract (no body).
    pub is_abstract: bool,
    /// Whether this method is static (no implicit receiver).
    pub is_static: bool,
    /// Attributes on the method declaration.
    pub attributes: Vec<crate::ast::Attribute>,
}

impl MethodInfo {
    /// Whether the method declares type parameters of its own, and so is
    /// compiled once per set of type arguments its calls bind, with no body
    /// shared by every one and no vtable slot. `generics` is read from the
    /// declaration, so this answers as
    /// [`FunctionDeclarationData::declares_type_parameters`](crate::ast::FunctionDeclarationData::declares_type_parameters)
    /// does for the statement the method was declared by.
    pub fn declares_type_parameters(&self) -> bool {
        !self.generics.is_empty()
    }

    /// Whether parameter `idx` (0-indexed into `params`, receiver excluded)
    /// was declared `out`. False when `is_out_flags` is empty or shorter than
    /// `params` — the canonical read path for the `is_out_flags` convention.
    pub fn is_param_out(&self, idx: usize) -> bool {
        self.is_out_flags.get(idx).copied().unwrap_or(false)
    }

    /// The guard parameter `idx` declares, if any.
    pub fn param_guard(&self, idx: usize) -> Option<Box<Expression>> {
        self.guards.get(idx).cloned().flatten()
    }
}

/// Definition of a class type.
#[derive(Debug, Clone)]
pub struct ClassDefinition {
    pub name: String,
    pub generics: Option<Vec<GenericDefinition>>,
    pub base_class: Option<String>,
    /// Generic args declared at `extends Base<...>`. Resolved in this class's
    /// generic-param scope, so a class generic `T` survives as `Generic("T")`
    /// here and is substituted by descendants that pin the chain.
    pub base_class_args: Option<Vec<Type>>,
    pub traits: Vec<String>,
    /// Generic args declared at each `implements Trait<...>`, keyed by trait
    /// name. Resolved in this class's generic-param scope, so a class generic
    /// `T` in `implements Gettable<T>` survives as `Generic("T")` here; a trait
    /// default method returning the trait's own param (`U`) is remapped
    /// `U → T → concrete` at the call site through this binding.
    pub trait_args: HashMap<String, Vec<Type>>,
    pub fields: Vec<(String, FieldInfo)>, // Preserves declaration order for constructor and layout
    pub methods: BTreeMap<String, MethodInfo>, // Deterministic method order
    pub module: String,
    /// Whether this class is abstract.
    pub is_abstract: bool,
    /// The methods this class declares with a body that is correct at every
    /// instantiation of the class, by the rule stated in
    /// [`crate::type_checker::runtime_settled`]. Filled once the class's bodies
    /// are checked; empty before then and for a class built outside the checker.
    pub runtime_settled_methods: BTreeSet<String>,
    /// Whether the `equals` this class runs is the equality `==` runs, as
    /// `TypeChecker::class_equality` answers it, so a reader of the
    /// definitions alone asks it. Recorded once the bodies are checked;
    /// false before then and for a class built outside the checker.
    pub has_equality: bool,
}

/// Definition of a trait type.
#[derive(Debug, Clone)]
pub struct TraitDefinition {
    pub name: String,
    pub generics: Option<Vec<GenericDefinition>>,
    pub parent_traits: Vec<String>,
    /// Generic args declared at each `extends ParentTrait<...>` site, keyed by
    /// the parent trait name. Each `Type` here is resolved in this trait's
    /// generic-param scope (e.g. `extends Transformable<S>` records `S` as a
    /// `Generic("S")` type that the implementing class will later substitute
    /// when computing the concrete signature.).
    pub parent_trait_args: BTreeMap<String, Vec<Type>>,
    pub methods: BTreeMap<String, MethodInfo>, // Deterministic method order
    pub module: String,
    /// Whether this is the copy trait: the one trait a module declares
    /// `@copy_trait`, whose `clone() Self` a copy of an implementing class
    /// calls. Set by the type checker once the marker's rules hold.
    pub is_copy_trait: bool,
    /// The methods whose default body is a field intrinsic's call alone: a
    /// class running one of these defaults has the `equals` or `hash` the
    /// compiler generates over its fields.
    pub generated_defaults: BTreeSet<String>,
}

/// Enum wrapper for different type definitions.
#[derive(Debug, Clone)]
pub enum TypeDefinition {
    Struct(StructDefinition),
    Enum(EnumDefinition),
    Generic(GenericDefinition),
    Alias(AliasDefinition),
    Class(ClassDefinition),
    Trait(TraitDefinition),
}

impl TypeDefinition {
    /// The methods this definition declares, keyed by name.
    ///
    /// Empty for the kinds that declare none: a struct is data, a generic
    /// parameter stands for a type rather than being one, and an alias spells
    /// another type whose own methods answer for it.
    pub fn methods(&self) -> Option<&BTreeMap<String, MethodInfo>> {
        match self {
            TypeDefinition::Enum(definition) => Some(&definition.methods),
            TypeDefinition::Class(definition) => Some(&definition.methods),
            TypeDefinition::Trait(definition) => Some(&definition.methods),
            TypeDefinition::Struct(_) | TypeDefinition::Generic(_) | TypeDefinition::Alias(_) => {
                None
            }
        }
    }

    /// The type parameters this definition declares, or `None` when it declares
    /// none or stands for a type rather than describing one.
    ///
    /// The three kinds that hold fields — a struct, a class and an enum — are
    /// each instantiated at concrete arguments and each need the instantiation
    /// found again later, so they answer here through one accessor rather than
    /// three copies of the same match.
    pub fn generics(&self) -> Option<&[GenericDefinition]> {
        match self {
            TypeDefinition::Struct(definition) => definition.generics.as_deref(),
            TypeDefinition::Class(definition) => definition.generics.as_deref(),
            TypeDefinition::Enum(definition) => definition.generics.as_deref(),
            TypeDefinition::Generic(_) | TypeDefinition::Alias(_) | TypeDefinition::Trait(_) => {
                None
            }
        }
    }
}

/// Collect all fields for a class by walking the inheritance chain from root to leaf.
///
/// Returns fields in declaration order: ancestor fields come before descendant fields.
/// This is the canonical field layout for class instances in codegen and MIR lowering.
// An ancestor's field type is returned in that ancestor's own generic
// parameters, with no mapping through `extends`, so an instantiation whose
// clause renames or reorders them reads the field at the wrong type. In
// `class Child<X, Y> extends Base<Y, X>`, a `Child<int, float>` reads `left`
// (declared `A`, bound to `Y` = float) as an int and `right` as a float, and a
// managed ancestor field is released by neither, so it leaks. Mapping each
// ancestor's field types through the chain's `extends` arguments aligns with
// `crate::mir::lowering::inherited_instantiation` for method symbols.
pub fn collect_class_fields_all<'a>(
    class_def: &'a ClassDefinition,
    type_definitions: &'a HashMap<String, TypeDefinition>,
) -> Vec<(&'a str, &'a FieldInfo)> {
    let mut chain: Vec<&ClassDefinition> = vec![class_def];
    let mut current = class_def;
    // Bounded by the number of definitions, like every other walk of this chain:
    // a circular `extends` is reported at the declaration, and that report has to
    // survive long enough to be printed.
    for _ in 0..=type_definitions.len() {
        let Some(base_name) = &current.base_class else {
            break;
        };
        match type_definitions.get(base_name) {
            Some(TypeDefinition::Class(base)) => {
                chain.push(base);
                current = base;
            }
            _ => break,
        }
    }
    chain.reverse(); // root class first
    chain
        .into_iter()
        .flat_map(|def| def.fields.iter().map(|(n, f)| (n.as_str(), f)))
        .collect()
}

/// The class `class_name` names followed by every class it extends, nearest
/// first.
///
/// The walk stops at the first name that is not a class, and after as many
/// steps as there are type definitions: a circular `extends` is reported where
/// the class is declared, and the definitions it leaves behind must not hang
/// whatever asks about them afterwards.
pub fn class_ancestry<'a>(
    class_name: &str,
    type_defs: &'a HashMap<String, TypeDefinition>,
) -> impl Iterator<Item = (&'a str, &'a ClassDefinition)> {
    let first = match type_defs.get_key_value(class_name) {
        Some((name, TypeDefinition::Class(def))) => Some((name.as_str(), def)),
        _ => None,
    };
    std::iter::successors(first, move |(_, def)| {
        let base = def.base_class.as_deref()?;
        match type_defs.get_key_value(base) {
            Some((name, TypeDefinition::Class(base_def))) => Some((name.as_str(), base_def)),
            _ => None,
        }
    })
    .take(type_defs.len())
}

/// Returns `true` if `class_name` or any class it extends implements
/// `trait_name`: lists it, or lists a trait that extends it, directly or
/// through other traits.
///
/// Conformance holds a class to every method of a listed trait's parent
/// traits, so the class answers for each of them as if it had named it.
pub fn class_implements_trait(
    class_name: &str,
    trait_name: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> bool {
    class_ancestry(class_name, type_defs).any(|(_, def)| {
        def.traits
            .iter()
            .any(|t| trait_is_or_extends(t, trait_name, type_defs))
    })
}

/// Returns `true` if `trait_name` is `ancestor` or extends it, directly or
/// through other traits.
pub fn trait_is_or_extends(
    trait_name: &str,
    ancestor: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> bool {
    trait_lineage_any(trait_name, type_defs, |name, _| name == ancestor)
}

/// Whether the class `class_name`, or a class it extends, implements the
/// copy trait, directly or through a trait that extends it.
pub fn implements_copy_trait(
    class_name: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> bool {
    class_ancestry(class_name, type_defs).any(|(_, def)| {
        def.traits.iter().any(|t| {
            trait_lineage_any(t, type_defs, |_, definition| {
                definition.is_some_and(|definition| definition.is_copy_trait)
            })
        })
    })
}

/// The name of the copy trait among `type_defs`: the trait the type checker
/// accepted the `@copy_trait` marker on, once a module has declared it.
pub fn copy_trait(type_defs: &HashMap<String, TypeDefinition>) -> Option<&str> {
    type_defs.values().find_map(|definition| match definition {
        TypeDefinition::Trait(definition) if definition.is_copy_trait => {
            Some(definition.name.as_str())
        }
        TypeDefinition::Trait(_)
        | TypeDefinition::Struct(_)
        | TypeDefinition::Enum(_)
        | TypeDefinition::Generic(_)
        | TypeDefinition::Class(_)
        | TypeDefinition::Alias(_) => None,
    })
}

/// Whether `matches` holds of `trait_name` or of a trait it extends, directly
/// or through other traits, given each name and its trait definition, if
/// any. Each trait is visited once, so a circular `extends` cannot hang the
/// walk.
fn trait_lineage_any(
    trait_name: &str,
    type_defs: &HashMap<String, TypeDefinition>,
    matches: impl Fn(&str, Option<&TraitDefinition>) -> bool,
) -> bool {
    let mut pending = vec![trait_name];
    let mut visited = std::collections::HashSet::new();
    while let Some(name) = pending.pop() {
        let definition = match type_defs.get(name) {
            Some(TypeDefinition::Trait(definition)) => Some(definition),
            Some(_) | None => None,
        };
        if matches(name, definition) {
            return true;
        }
        if !visited.insert(name) {
            continue;
        }
        if let Some(definition) = definition {
            pending.extend(definition.parent_traits.iter().map(String::as_str));
        }
    }
    false
}

/// Returns `true` if `class_name` is `ancestor` or extends it, directly or
/// through other classes.
pub fn class_is_or_extends(
    class_name: &str,
    ancestor: &str,
    type_defs: &HashMap<String, TypeDefinition>,
) -> bool {
    class_ancestry(class_name, type_defs).any(|(name, _)| name == ancestor)
}

/// The nearest class, starting at `class_name` itself, that declares
/// `method_name`, with that declaration.
pub fn class_method_declaration<'a>(
    class_name: &str,
    method_name: &str,
    type_defs: &'a HashMap<String, TypeDefinition>,
) -> Option<(&'a str, &'a MethodInfo)> {
    class_ancestry(class_name, type_defs)
        .find_map(|(name, def)| def.methods.get(method_name).map(|method| (name, method)))
}

/// Where the body a class receiver runs for one method comes from, as
/// [`resolve_method_source`] decides it.
#[derive(Debug, Clone, Copy)]
pub enum MethodSource<'a> {
    /// The nearest class in the `extends` chain that gives the method a body.
    Declared {
        class: &'a str,
        info: &'a MethodInfo,
    },
    /// A trait default filling a method no class in the chain gives a body.
    Default(TraitDefault<'a>),
    /// Only abstract declarations, and no default to fill them: `class` is the
    /// nearest class declaring the method.
    AbstractOnly {
        class: &'a str,
        info: &'a MethodInfo,
    },
}

/// A default body a trait supplies to a class, and where the class reaches it.
#[derive(Debug, Clone, Copy)]
pub struct TraitDefault<'a> {
    /// The nearest class in the chain whose `implements` list reaches the trait.
    pub class_level: &'a str,
    /// The trait declaring the default.
    pub trait_name: &'a str,
    /// The default's signature.
    pub info: &'a MethodInfo,
    /// Whether the default is one the compiler generates over the fields of
    /// the class running it ([`TraitDefinition::generated_defaults`]).
    pub is_generated: bool,
}

impl<'a> TraitDefault<'a> {
    /// The class whose own body this default is, run by a `class_name`
    /// receiver: `class_name` itself when the default is generated, since it
    /// compares or folds the fields of the class running it, those a
    /// subclass adds included; else the class whose `implements` list
    /// supplies it.
    pub fn owner<'s>(&self, class_name: &'s str) -> &'s str
    where
        'a: 's,
    {
        if self.is_generated {
            class_name
        } else {
            self.class_level
        }
    }
}

/// Whether the trait `trait_name` declares `method_name` as a default the
/// compiler generates over the fields of the class running it.
fn is_generated_default(
    type_defs: &HashMap<String, TypeDefinition>,
    trait_name: &str,
    method_name: &str,
) -> bool {
    matches!(
        type_defs.get(trait_name),
        Some(TypeDefinition::Trait(definition))
            if definition.generated_defaults.contains(method_name)
    )
}

/// Whether a `class_name` receiver runs a `method_name` generated over its
/// own fields, which is a body of its own even where a class it extends runs
/// one too.
pub fn runs_generated_method(
    type_defs: &HashMap<String, TypeDefinition>,
    class_name: &str,
    method_name: &str,
) -> bool {
    matches!(
        resolve_method_source(type_defs, class_name, method_name),
        Some(MethodSource::Default(default)) if default.is_generated
    )
}

impl<'a> MethodSource<'a> {
    /// The signature of the declaration this source resolves to.
    pub fn info(&self) -> &'a MethodInfo {
        match self {
            MethodSource::Declared { info, .. } | MethodSource::AbstractOnly { info, .. } => info,
            MethodSource::Default(default) => default.info,
        }
    }
}

/// Which body a `class_name` receiver runs for `method_name`.
///
/// The class wins: the nearest class in the `extends` chain that declares the
/// method with a body supplies it, whatever the traits any class in the chain
/// lists. Only when no class gives it a body does a trait default fill it —
/// the nearest class's `implements` list first, in declaration order, each
/// trait before its parent traits. The nearest declaration being abstract
/// shadows every body above it, so a class re-declaring an inherited method
/// abstract leaves it to its descendants; it does not block a default, and is
/// the answer only when no default exists. A `drop` that is not the hook is an
/// ordinary body, so it shadows every hook above it just as any other method
/// would.
pub fn resolve_method_source<'a>(
    type_defs: &'a HashMap<String, TypeDefinition>,
    class_name: &str,
    method_name: &str,
) -> Option<MethodSource<'a>> {
    let mut abstract_declaration = None;
    for (class, def) in class_ancestry(class_name, type_defs) {
        match def.methods.get(method_name) {
            Some(info) if !info.is_abstract => return Some(MethodSource::Declared { class, info }),
            Some(info) => {
                abstract_declaration = Some(MethodSource::AbstractOnly { class, info });
                break;
            }
            None => {}
        }
    }
    inherited_trait_default(type_defs, class_name, method_name)
        .map(MethodSource::Default)
        .or(abstract_declaration)
}

/// Whether a class still being declared — its own `methods` and `traits`,
/// extending `base` — runs a body for `method_name` in the order
/// [`resolve_method_source`] states, where the class itself is not yet in
/// `type_defs` to be resolved.
pub fn declared_class_has_body(
    type_defs: &HashMap<String, TypeDefinition>,
    methods: &BTreeMap<String, MethodInfo>,
    traits: &[String],
    base: &str,
    method_name: &str,
) -> bool {
    methods
        .get(method_name)
        .is_some_and(|method| !method.is_abstract)
        || trait_default_among(type_defs, traits, method_name).is_some()
        || matches!(
            resolve_method_source(type_defs, base, method_name),
            Some(MethodSource::Declared { .. } | MethodSource::Default(_))
        )
}

/// The trait default a `class_name` receiver would inherit for `method_name`
/// were no class in its chain to give the method a body: the class's own
/// traits by [`trait_default_among`], then each base's in turn.
pub fn inherited_trait_default<'a>(
    type_defs: &'a HashMap<String, TypeDefinition>,
    class_name: &str,
    method_name: &str,
) -> Option<TraitDefault<'a>> {
    class_ancestry(class_name, type_defs).find_map(|(class_level, def)| {
        trait_default_among(type_defs, &def.traits, method_name).map(|(trait_name, info)| {
            TraitDefault {
                class_level,
                trait_name,
                info,
                is_generated: is_generated_default(type_defs, trait_name, method_name),
            }
        })
    })
}

/// The trait method a `class_name` receiver reaches for `method_name` when no
/// class in its chain declares it and no trait supplies a default: the
/// abstract declaration of a trait the chain implements, which only an
/// abstract class may leave without a body. Searched in the order
/// [`inherited_trait_default`] uses.
pub fn inherited_trait_requirement<'a>(
    type_defs: &'a HashMap<String, TypeDefinition>,
    class_name: &str,
    method_name: &str,
) -> Option<TraitDefault<'a>> {
    class_ancestry(class_name, type_defs).find_map(|(class_level, def)| {
        def.traits.iter().find_map(|listed| {
            trait_lineage(type_defs, listed).find_map(|(trait_name, trait_def)| {
                trait_def.methods.get(method_name).map(|info| TraitDefault {
                    class_level,
                    trait_name,
                    info,
                    is_generated: trait_def.generated_defaults.contains(method_name),
                })
            })
        })
    })
}

/// The first of `traits`, in the order a class lists them, to supply a default
/// `method_name` — itself or through a parent trait — paired with the trait
/// that declares the default and its signature.
pub fn trait_default_among<'a>(
    type_defs: &'a HashMap<String, TypeDefinition>,
    traits: &'a [String],
    method_name: &str,
) -> Option<(&'a str, &'a MethodInfo)> {
    traits
        .iter()
        .find_map(|trait_name| find_trait_default_method(type_defs, trait_name, method_name))
}

/// Returns `true` if an instance of `class_name` stores a vtable pointer as the
/// first word (offset 0) of its heap payload.
///
/// A class that is abstract or implements a trait uses it for virtual
/// dispatch. A class that extends another uses it to be released as what it
/// is: held at its base class, it is released through its own vtable's drop
/// slot, which knows the fields the base does not. A class another class
/// extends uses it to reach a subclass's override from a receiver typed as
/// the base, so an instance of the base itself carries the vtable that call
/// reads. So a class with a null vtable word is never held at a type other
/// than its own, bar a trait's, and is never called through a slot.
pub fn class_needs_vtable(class_name: &str, type_defs: &HashMap<String, TypeDefinition>) -> bool {
    match type_defs.get(class_name) {
        Some(TypeDefinition::Class(cd)) => {
            cd.is_abstract
                || !cd.traits.is_empty()
                || cd.base_class.is_some()
                || class_is_extended(class_name, type_defs)
        }
        Some(
            TypeDefinition::Trait(_)
            | TypeDefinition::Struct(_)
            | TypeDefinition::Enum(_)
            | TypeDefinition::Generic(_)
            | TypeDefinition::Alias(_),
        )
        | None => false,
    }
}

/// Whether some class names `class_name` as the class it extends.
pub fn class_is_extended(class_name: &str, type_defs: &HashMap<String, TypeDefinition>) -> bool {
    type_defs.values().any(|definition| {
        matches!(definition, TypeDefinition::Class(class) if class.base_class.as_deref() == Some(class_name))
    })
}

/// `trait_name` and every trait it extends, each once, breadth-first with each
/// trait's parents in the order it lists them: a trait comes before the traits
/// it extends, and an earlier-listed parent before a later one. A name that
/// registers no trait is passed over.
pub fn trait_lineage<'a>(
    type_defs: &'a HashMap<String, TypeDefinition>,
    trait_name: &str,
) -> impl Iterator<Item = (&'a str, &'a TraitDefinition)> {
    let mut pending: std::collections::VecDeque<&'a str> = type_defs
        .get_key_value(trait_name)
        .map(|(name, _)| name.as_str())
        .into_iter()
        .collect();
    let mut visited = HashSet::new();
    std::iter::from_fn(move || loop {
        let name = pending.pop_front()?;
        if !visited.insert(name) {
            continue;
        }
        let Some(TypeDefinition::Trait(trait_def)) = type_defs.get(name) else {
            continue;
        };
        pending.extend(trait_def.parent_traits.iter().map(String::as_str));
        return Some((name, trait_def));
    })
}

/// Finds the default (non-abstract) `method_name` a trait or one of its parent
/// traits supplies, in [`trait_lineage`] order, returning the trait that
/// declares it with its signature. The first listed parent wins over a later
/// one — the order a class's own `implements` list follows.
pub fn find_trait_default_method<'a>(
    type_defs: &'a HashMap<String, TypeDefinition>,
    trait_name: &str,
    method_name: &str,
) -> Option<(&'a str, &'a MethodInfo)> {
    trait_lineage(type_defs, trait_name).find_map(|(name, trait_def)| {
        trait_def
            .methods
            .get(method_name)
            .filter(|method| !method.is_abstract)
            .map(|method| (name, method))
    })
}

/// What a closure or nested function body captures under one mention.
#[derive(Debug, Clone, Copy)]
pub struct CapturedBinding {
    /// Whether the binding was declared `var`.
    pub mutable: bool,
}

/// Context holds the current state of the type checking process, including
/// variable scopes, return types for functions, and loop depth.
pub struct Context {
    /// Stack of scopes for variables. Each scope maps names to SymbolInfo.
    pub scopes: Vec<HashMap<String, SymbolInfo>>,
    /// The identity of each scope in `scopes`, never reused within a check,
    /// so a binding is told from one of the same name in another scope by
    /// the scope that declares it ([`Self::declaring_scope`]).
    scope_ids: Vec<usize>,
    /// The identity the next scope entered takes.
    next_scope_id: usize,
    /// Stack of scopes for type definitions (e.g. generics inside a function/struct).
    pub type_definitions: Vec<HashMap<String, TypeDefinition>>,
    /// The index in `scopes` where each closure or nested function being
    /// checked starts, innermost last. A named top-level function or method
    /// opens none: it captures nothing.
    pub capturing_body_scopes: Vec<usize>,
    /// Stack of expected return types for the current function(s).
    pub return_types: Vec<Type>,
    /// Stack of inferred return types (used for lambdas/functions without explicit return type).
    pub inferred_return_types: Vec<Option<Vec<(Type, Span)>>>,
    /// Whether the function being checked writes its return type as `Self`.
    /// A value returned there reaches the caller at the receiver's own class,
    /// not as a trait value, so returning `self` hands nothing on.
    pub returns_written_self: bool,
    /// How many loops a `break` or `continue` written here could control:
    /// those opened since the innermost function, closure or pass body.
    pub loop_depth: usize,
    /// Each enclosing pass body, innermost last.
    pass_bodies: Vec<OpenPassBody>,
    /// How many bodies the device runs enclose the code being checked: each
    /// `forall` routed there, and each `gpu frame`.
    pub gpu_for_depth: usize,
    /// Whether we are currently inside a GPU function.
    pub in_gpu_function: bool,
    /// Whether we are currently checking the initializer of a gpu-resident
    /// binding (`gpu let` / `gpu var`). The initializer is written in host
    /// scope but its values land in a device buffer, so the device's scalar
    /// widths apply to it — see [`crate::type_checker::float_literals`].
    pub in_gpu_resident_initializer: bool,
    /// The type the collection or tuple literal about to be checked is
    /// declared to be (`[[int?; 1]; 2]` for a binding written so, a returned
    /// value of a function returning it, a value assigned to a place of that
    /// type or an argument passed for a parameter of it), so each literal
    /// nested in it is built at the type declared for its position and an
    /// optional declared there lifts the bare values written there.
    pub declared_literal: Option<Type>,
    /// The lambda literal about to be checked that a `let` of a body binds,
    /// by its id, with the name it is bound to: the function device code
    /// calling that name runs.
    pub let_bound_lambda: Option<(usize, String)>,
    /// Whether we are currently inside any function.
    pub in_function: bool,
    /// Whether we are currently inside an async function.
    pub in_async_function: bool,
    /// Name of the current class being checked (for self resolution).
    pub current_class: Option<String>,
    /// Name of the function or method whose body is being checked, `None` at
    /// top level. Paired with `current_class` it names the declaration a
    /// generic-parameter requirement is recorded against.
    pub current_function: Option<String>,
    /// Name of the outermost function or method around the body being
    /// checked: `current_function`, or the one a nested function is declared
    /// in, whose type parameters its body spells.
    pub outermost_function: Option<String>,
    /// Name of the base class of the current class (for super resolution).
    pub current_base_class: Option<String>,
    /// The type the current class, trait or enum's own name stands for
    /// inside its body: the definition at its own generic parameters.
    pub current_class_type: Option<Type>,
    /// What `Self` and `self` name inside the current body: the class or
    /// enum itself, or inside a trait the trait's own `Self` parameter, which
    /// stands for each class implementing it. Kept apart from
    /// `current_class_type` because inside a trait the trait's own name still
    /// names a value of the trait type.
    pub current_self_type: Option<Type>,
    /// Whether we are currently inside a static method (cannot use `self`).
    pub in_static_method: bool,
    /// Whether a field initializer is being checked. It runs before any
    /// instance exists, so it cannot read `self`.
    pub in_field_initializer: bool,
    /// Escape summaries for all functions analyzed so far.
    /// Keyed by qualified function name (`"fn_name"` or `"ClassName_method"`).
    /// Populated during escape analysis; empty until then.
    pub escape_summaries: HashMap<FunctionId, EscapeSummary>,
    /// The function value each read of a local holds where it is read, and
    /// the lambdas built lent, as the escape walk computing
    /// `escape_summaries` found them. Empty until then.
    pub(crate) held_functions: HeldFunctions,
    /// Expression spans that are exempt from must_use checking because they
    /// occupy a tail position in a non-void function body. Spans in this set
    /// are implicit return values rather than discarded values, and must not
    /// trigger MER_OWN_004 even if their type carries @must_use.
    pub must_use_exempt_spans: HashSet<Span>,
    /// Expression statements checked as statements whose value the construct
    /// around them reads, not the function: the branches' last statements of
    /// an `if` that ends a match arm.
    pub read_value_spans: HashSet<Span>,
    /// The ids of the `match` and conditional expressions and the `if`
    /// statements about to be checked whose value nobody reads: one standing
    /// alone as a statement, and one ending an arm of such a match. Each is taken by its own node,
    /// so a construct nested elsewhere inside it is judged by where it stands.
    pub unread_values: HashSet<usize>,
}

impl Context {
    /// Whether the code being checked runs on a device: a GPU function's
    /// body, or the body of a `forall`.
    pub fn is_device_code(&self) -> bool {
        self.in_gpu_function || self.gpu_for_depth > 0
    }

    /// The device code being checked, as a diagnostic names it: the body of
    /// a `forall` the device runs, or a GPU function.
    pub fn device_code_name(&self) -> &'static str {
        if self.gpu_for_depth > 0 {
            "a 'gpu forall' body"
        } else {
            "a 'gpu fn'"
        }
    }

    pub fn new() -> Self {
        Self {
            scopes: vec![HashMap::new()],
            scope_ids: vec![0],
            next_scope_id: 1,
            type_definitions: vec![HashMap::new()],
            capturing_body_scopes: Vec::new(),
            return_types: Vec::new(),
            inferred_return_types: Vec::new(),
            returns_written_self: false,
            loop_depth: 0,
            pass_bodies: Vec::new(),
            gpu_for_depth: 0,
            in_gpu_function: false,
            in_gpu_resident_initializer: false,
            declared_literal: None,
            let_bound_lambda: None,
            in_function: false,
            in_async_function: false,
            current_class: None,
            current_function: None,
            outermost_function: None,
            current_base_class: None,
            current_class_type: None,
            current_self_type: None,
            in_static_method: false,
            in_field_initializer: false,
            escape_summaries: HashMap::new(),
            held_functions: HeldFunctions::default(),
            must_use_exempt_spans: HashSet::new(),
            read_value_spans: HashSet::new(),
            unread_values: HashSet::new(),
        }
    }

    /// Whether the value of the expression statement at `span` is read: it
    /// is the tail value its function returns, or the value of a branch the
    /// construct around it yields.
    pub fn reads_statement_value(&self, span: &Span) -> bool {
        self.must_use_exempt_spans.contains(span) || self.read_value_spans.contains(span)
    }

    /// Enters a new scope (e.g., block, function).
    pub fn enter_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.scope_ids.push(self.next_scope_id);
        self.next_scope_id += 1;
        self.type_definitions.push(HashMap::new());
    }

    /// Exits the current scope.
    pub fn exit_scope(&mut self) {
        self.scopes.pop();
        self.scope_ids.pop();
        self.type_definitions.pop();
    }

    /// The identity of the scope the binding `name` resolves to is declared
    /// in: two mentions of one name name the same binding exactly when they
    /// answer the same scope.
    pub fn declaring_scope(&self, name: &str) -> Option<usize> {
        let (depth, _) =
            (self.scopes.iter().enumerate().rev()).find(|(_, scope)| scope.contains_key(name))?;
        self.scope_ids.get(depth).copied()
    }

    /// What the binding `info`, which `name` resolves to, is to a read of it.
    pub fn read_binding(&self, name: &str, info: &SymbolInfo) -> ReadBinding {
        let declared = (self.declared_in_body(name), info.is_lent_parameter());
        match (declared, info.declaration_keyword_start) {
            ((false, _), _) => ReadBinding::Module,
            ((true, true), _) => ReadBinding::Argument,
            ((true, false), Some(start)) => ReadBinding::Let(start),
            ((true, false), None) => ReadBinding::Local,
        }
    }

    /// Whether the binding `name` resolves to is declared inside a body — a
    /// local, a parameter, a nested function — rather than at module scope.
    pub fn declared_in_body(&self, name: &str) -> bool {
        (self.scopes.iter().enumerate().rev())
            .find(|(_, scope)| scope.contains_key(name))
            .is_some_and(|(depth, _)| depth > 0)
    }

    /// Enters the scope of a closure or nested function body, which captures
    /// the bindings of every scope outside it, and returns the body scope's
    /// identity, as [`Self::declaring_scope`] answers it. Identities grow as
    /// scopes open, so a binding a read in the body names is declared outside
    /// it exactly when its scope's identity is smaller.
    pub fn enter_capturing_body(&mut self) -> usize {
        self.capturing_body_scopes.push(self.scopes.len());
        self.enter_scope();
        self.next_scope_id - 1
    }

    /// Exits the scope of a closure or nested function body.
    pub fn exit_capturing_body(&mut self) {
        self.exit_scope();
        self.capturing_body_scopes.pop();
    }

    /// The binding `name` resolves to, when the body being checked captures
    /// it: it is declared outside the innermost closure or nested function.
    /// `self` is never in `scopes`; inside such a body it is always captured.
    pub fn captured_binding(&self, name: &str) -> Option<CapturedBinding> {
        let &body_scope = self.capturing_body_scopes.last()?;
        if name == "self" {
            return Some(CapturedBinding { mutable: true });
        }
        let (depth, info) = (self.scopes.iter().enumerate().rev())
            .find_map(|(depth, scope)| scope.get(name).map(|info| (depth, info)))?;
        (depth < body_scope).then_some(CapturedBinding {
            mutable: info.mutable,
        })
    }

    /// Increments loop depth when entering a loop.
    pub fn enter_loop(&mut self) {
        self.loop_depth += 1;
    }

    /// Decrements loop depth when exiting a loop.
    pub fn exit_loop(&mut self) {
        if self.loop_depth > 0 {
            self.loop_depth -= 1;
        }
    }

    /// Opens a pass body: until [`Self::exit_pass_body`], a `return` ends the
    /// pass for its index rather than the enclosing function, and the loops
    /// around the pass are out of reach of a `break` or `continue`.
    pub fn enter_pass_body(&mut self, pass: PassBody) {
        self.pass_bodies.push(OpenPassBody {
            pass,
            return_depth: self.return_types.len(),
            outer_loop_depth: std::mem::take(&mut self.loop_depth),
        });
    }

    /// Closes the pass body [`Self::enter_pass_body`] opened.
    pub fn exit_pass_body(&mut self) {
        if let Some(body) = self.pass_bodies.pop() {
            self.loop_depth = body.outer_loop_depth;
        }
    }

    /// The pass body a jump written here belongs to: the innermost one,
    /// unless a function or closure opened inside it owns the jump instead.
    pub fn enclosing_pass_body(&self) -> Option<PassBody> {
        self.pass_bodies
            .last()
            .filter(|body| body.return_depth == self.return_types.len())
            .map(|body| body.pass)
    }

    /// Defines a symbol (variable, function, etc.) in the current (innermost) scope.
    pub fn define(&mut self, name: String, info: SymbolInfo) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, info);
        }
    }

    /// Defines `name` in the scope `beside` resolves in, so it lives exactly
    /// as long as that binding; nothing is defined when `beside` resolves
    /// nowhere.
    pub fn define_beside(&mut self, beside: &str, name: String, info: SymbolInfo) {
        if let Some(scope) = (self.scopes.iter_mut().rev()).find(|scope| scope.contains_key(beside))
        {
            scope.insert(name, info);
        }
    }

    /// Every name defined beside `root` whose spelling starts with `prefix`,
    /// in the scope `root` resolves in.
    pub fn names_beside(&self, root: &str, prefix: &str) -> Vec<String> {
        let scope = (self.scopes.iter().rev()).find(|scope| scope.contains_key(root));
        (scope.into_iter().flat_map(HashMap::keys))
            .filter(|name| name.starts_with(prefix))
            .cloned()
            .collect()
    }

    /// Defines a type in the current scope.
    pub fn define_type(&mut self, name: String, def: TypeDefinition) {
        if let Some(scope) = self.type_definitions.last_mut() {
            scope.insert(name, def);
        }
    }

    /// Updates the type of a defined symbol in the current (innermost) scope.
    pub fn update_symbol_type(&mut self, name: &str, new_type: Type) {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(info) = scope.get_mut(name) {
                info.ty = new_type;
                return;
            }
        }
    }

    /// Sets where the innermost binding `name` resolves to lives.
    pub fn set_residency(&mut self, name: &str, residency: BindingResidency) {
        let info = (self.scopes.iter_mut().rev()).find_map(|scope| scope.get_mut(name));
        if let Some(info) = info {
            info.residency = residency;
        }
    }

    /// Resolves a symbol by name, searching from the innermost scope outwards.
    /// Returns a reference to avoid cloning; callers should clone only when mutation is needed.
    pub fn resolve_info(&self, name: &str) -> Option<&SymbolInfo> {
        for scope in self.scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return Some(info);
            }
        }
        None
    }

    /// The value binding `name` resolves to, unless a type parameter of that
    /// name declared in the same scope or an inner one hides it: a value
    /// parameter (`Size` in `class Buf<T, Size>`) is declared as a type
    /// parameter, and inside its class it is the parameter, not a constant
    /// an enclosing scope declares under the same name.
    pub fn resolve_value_info(&self, name: &str) -> Option<&SymbolInfo> {
        let scopes = self.scopes.iter().zip(&self.type_definitions).rev();
        for (values, types) in scopes {
            if matches!(types.get(name), Some(TypeDefinition::Generic(_))) {
                return None;
            }
            if let Some(info) = values.get(name) {
                return Some(info);
            }
        }
        None
    }

    /// Checks if a variable is mutable.
    pub fn is_mutable(&self, name: &str) -> bool {
        for scope in self.scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return info.mutable;
            }
        }
        false
    }

    /// Checks if a variable is a constant.
    pub fn is_constant(&self, name: &str) -> bool {
        for scope in self.scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return info.is_constant;
            }
        }
        false
    }

    /// Marks a symbol as consumed. Returns true if it was already consumed.
    pub fn mark_consumed(&mut self, name: &str) -> bool {
        for scope in self.scopes.iter_mut().rev() {
            if let Some(info) = scope.get_mut(name) {
                if info.consumed {
                    return true;
                }
                info.consumed = true;
                return false;
            }
        }
        false
    }

    /// Checks if a symbol has been consumed.
    pub fn is_consumed(&self, name: &str) -> bool {
        for scope in self.scopes.iter().rev() {
            if let Some(info) = scope.get(name) {
                return info.consumed;
            }
        }
        false
    }

    /// The linear variables the innermost scope declares and has not
    /// consumed, each with where it is declared, in source order. A
    /// parameter is not one: its caller hands it over.
    pub fn get_unconsumed_linear_vars(&self) -> Vec<(String, Span)> {
        let Some(scope) = self.scopes.last() else {
            return Vec::new();
        };
        let mut unconsumed: Vec<(String, Span)> = (scope.iter())
            .filter(|(_, info)| matches!(info.ty.kind, TypeKind::Linear(_)) && !info.consumed)
            .filter(|(_, info)| !info.is_parameter)
            .map(|(name, info)| (name.clone(), info.declared_at.unwrap_or(info.ty.span)))
            .collect();
        unconsumed.sort_by_key(|(_, span)| (span.start, span.end));
        unconsumed
    }

    /// Resolves a type definition, searching from the innermost scope outwards.
    pub fn resolve_type_definition(&self, name: &str) -> Option<&TypeDefinition> {
        for scope in self.type_definitions.iter().rev() {
            if let Some(def) = scope.get(name) {
                return Some(def);
            }
        }
        None
    }

    /// Enters a class context for self/super resolution.
    pub fn enter_class(
        &mut self,
        class_name: String,
        base_class: Option<String>,
        class_type: Type,
    ) {
        self.current_class = Some(class_name);
        self.current_base_class = base_class;
        self.current_self_type = Some(class_type.clone());
        self.current_class_type = Some(class_type);
    }

    /// Reads `Self` and `self` inside the class context as `self_type`, which
    /// inside a trait is the trait's own `Self` parameter rather than the
    /// trait.
    pub fn set_self_type(&mut self, self_type: Type) {
        self.current_self_type = Some(self_type);
    }

    /// Exits the current class context.
    pub fn exit_class(&mut self) {
        self.current_class = None;
        self.current_base_class = None;
        self.current_class_type = None;
        self.current_self_type = None;
    }

    /// Returns true if we are currently inside a class context.
    pub fn in_class(&self) -> bool {
        self.current_class.is_some()
    }
    /// Snapshots the consumed state of all linear variables in all scopes.
    /// Returns a list of scopes, each containing a list of (variable name, consumed state).
    pub fn snapshot_linear_state(&self) -> Vec<Vec<(String, bool)>> {
        self.scopes
            .iter()
            .map(|scope| {
                scope
                    .iter()
                    .filter(|(_, info)| matches!(info.ty.kind, TypeKind::Linear(_)))
                    .map(|(k, v)| (k.clone(), v.consumed))
                    .collect()
            })
            .collect()
    }

    /// Restores the consumed state of linear variables from a snapshot.
    pub fn restore_linear_state(&mut self, snapshot: Vec<Vec<(String, bool)>>) {
        for (i, scope_snapshot) in snapshot.into_iter().enumerate() {
            if i < self.scopes.len() {
                let scope = &mut self.scopes[i];
                for (name, consumed) in scope_snapshot {
                    if let Some(info) = scope.get_mut(&name) {
                        info.consumed = consumed;
                    }
                }
            }
        }
    }
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}
