// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::ast::attributes::Attribute;
use crate::ast::common::{FunctionProperties, MemberVisibility, Parameter, RuntimeKind};
use crate::ast::expression::{Expression, ExpressionKind, LambdaData};
use crate::error::syntax::Span;
use crate::lexer::BufferedComment;
use std::hash::{Hash, Hasher};

/// Data for a function declaration, boxed to reduce `StatementKind` enum size.
#[derive(Debug, Clone, Eq)]
pub struct FunctionDeclarationData {
    pub name: String,
    /// Source range of the declared name, so a diagnostic about the function
    /// itself can point at the name rather than at a neighbouring parameter or
    /// return type. Empty for declarations built programmatically, which have
    /// no source text to point at.
    pub name_span: Span,
    pub generics: Option<Vec<Expression>>,
    pub params: Vec<Parameter>,
    pub return_type: Option<Box<Expression>>,
    /// Body is None for abstract functions in traits/abstract classes.
    pub body: Option<Box<Statement>>,
    pub properties: FunctionProperties,
    pub attributes: Vec<Attribute>,
}

/// Equality and hashing ignore `name_span`, matching [`IdNode`], where a node's
/// source location is metadata rather than part of its identity. This keeps a
/// declaration built by the AST factory (which has no source text, so no span)
/// equal to the same declaration produced by the parser.
impl PartialEq for FunctionDeclarationData {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.generics == other.generics
            && self.params == other.params
            && self.return_type == other.return_type
            && self.body == other.body
            && self.properties == other.properties
            && self.attributes == other.attributes
    }
}

impl Hash for FunctionDeclarationData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        self.generics.hash(state);
        self.params.hash(state);
        self.return_type.hash(state);
        self.body.hash(state);
        self.properties.hash(state);
        self.attributes.hash(state);
    }
}

/// The parameter name that spells out a method's receiver.
pub const RECEIVER_PARAM_NAME: &str = "self";

/// The method name a type declares to run code when its last reference is released.
pub const DROP_HOOK_NAME: &str = "drop";

impl FunctionDeclarationData {
    /// Whether the declaration names type parameters of its own, as in
    /// `fn m<T>(x T) T`. A method that does is compiled once per set of type
    /// arguments its calls bind: it has no body shared by every type argument
    /// and no vtable slot.
    pub fn declares_type_parameters(&self) -> bool {
        self.generics
            .as_ref()
            .is_some_and(|generics| !generics.is_empty())
    }

    /// Whether the parameter list opens with the receiver, as in `fn size(self) int`.
    pub fn declares_receiver(&self) -> bool {
        self.params
            .first()
            .is_some_and(|p| p.name == RECEIVER_PARAM_NAME)
    }

    /// The parameters a caller supplies. A method of a class, trait or enum
    /// receives its instance implicitly, so a leading `self` names that receiver
    /// rather than adding an argument; counting it again would give the method
    /// one more parameter than any call site passes.
    pub fn explicit_params(&self) -> &[Parameter] {
        if self.declares_receiver() {
            &self.params[1..]
        } else {
            &self.params
        }
    }

    /// The guard each parameter a caller supplies declares, in order; `None`
    /// for a parameter without one.
    pub fn explicit_param_guards(&self) -> Vec<Option<Box<Expression>>> {
        (self.explicit_params().iter())
            .map(|param| param.guard.clone())
            .collect()
    }

    /// Whether this method of a class or trait is the drop hook: an instance
    /// method named `drop` that a caller passes nothing. The receiver is
    /// implicit on those methods, so `fn drop(self)` and `fn drop()` are the
    /// same hook.
    ///
    /// The hook is also callable as `value.drop()`. That call consumes the value
    /// and releases it on the spot rather than invoking the hook as a method, so
    /// the hook still runs once.
    pub fn is_drop_hook(&self) -> bool {
        self.name == DROP_HOOK_NAME
            && self.explicit_params().is_empty()
            && !self.properties.is_static
    }
}

/// Data for a class declaration, boxed to reduce `StatementKind` enum size.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClassData {
    pub name: Box<Expression>,
    pub generics: Option<Vec<Expression>>,
    pub base_class: Option<Box<Expression>>,
    pub traits: Vec<Expression>,
    pub body: Vec<Statement>,
    pub visibility: MemberVisibility,
    pub is_abstract: bool,
    pub attributes: Vec<Attribute>,
}

/// Represents the type of an if statement
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IfStatementType {
    If,
    Unless,
}

/// Represents the type of a while statement
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WhileStatementType {
    While,
    Until,
    DoWhile,
    DoUntil,
    Forever, // Endless loop
}

/// Represents the type of a variable
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VariableDeclarationType {
    Mutable,
    Immutable,
    Constant,
    /// A class field declared with no mutability keyword, as in `total int`.
    ///
    /// It binds exactly as `Mutable` does — the field is writable — and the
    /// variant exists only so the canonical rendering can write the field back
    /// the way it was written instead of inventing a `var` the author never
    /// typed. Every reader that asks whether a binding is mutable must answer
    /// the same for this as for [`VariableDeclarationType::Mutable`].
    Unmarked,
}

/// The comments written around one field of a struct or variant of an enum.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct MemberComments {
    /// Comments on their own lines above the member.
    pub leading: Vec<BufferedComment>,
    /// The comment after the member on its own line.
    pub trailing: Option<BufferedComment>,
}

/// Trivia (comments and whitespace metadata) attached to a statement.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct StatementTrivia {
    /// Comments that precede the statement.
    pub leading_comments: Vec<BufferedComment>,
    /// An optional comment on the same line as the statement.
    pub trailing_comment: Option<BufferedComment>,
    /// On a block, the comment written after the header that opens it, on
    /// the header's own line (`for x in xs // each one`). The header is not
    /// finished until its block is, so without its own slot the comment would
    /// be claimed by the block's first statement and move down a line.
    pub opening_comment: Option<BufferedComment>,
    /// On a struct or enum, the comments around each field or variant, in
    /// declaration order. A field or variant is an expression and carries no
    /// trivia of its own, so its comments are kept here beside it.
    pub member_comments: Vec<MemberComments>,
    /// Comments written on their own lines after the statement, which no
    /// later statement claimed because none follows it in its block.
    pub trailing_lines: Vec<BufferedComment>,
    /// The modifiers the source wrote that say nothing the rest of the
    /// declaration does not already say.
    pub written_modifiers: WrittenModifiers,
    /// The statement the source wrote, when it parses to another one.
    pub written_form: WrittenForm,
}

/// The statement a statement was written as, when the parser builds it as a
/// different one.
///
/// `if let PATTERN = value` parses to a `match` on the value with a branch for
/// the pattern and a default branch for the `else`, and `while let` to a
/// `forever` loop around such a `match` whose default branch breaks. Every
/// pass reads the `match`; only the formatter reads this, to write back the
/// statement the author wrote rather than the one it parsed to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WrittenForm {
    /// The statement is written as it parsed.
    #[default]
    AsParsed,
    /// A `match` written `if let` (or `if var`).
    IfLet,
    /// A `forever` loop written `while let` (or `while var`).
    WhileLet,
}

/// Keywords a declaration may be written with that carry no meaning of their
/// own.
///
/// `public` is the default visibility, and `abstract` on a method says what
/// its missing body already says. No pass but the formatter reads either one —
/// and the formatter can only write back what the tree remembers, so a keyword
/// nothing records is a keyword every rewrite deletes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct WrittenModifiers {
    /// The declaration was written `public`.
    pub public: bool,
    /// The declaration was written `abstract`.
    pub is_abstract: bool,
}

/// Where a binding's value physically lives. Residency is a binding
/// attribute orthogonal to the value's type — the same `Array<int, 3>`
/// can be either host- or gpu-resident. The `gpu` keyword on a `let` /
/// `var` is the only source of `Gpu`; absence of the keyword means
/// `Host`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BindingResidency {
    /// Standard host-side binding (`let x = ...`, `var x = ...`).
    #[default]
    Host,
    /// Device-resident binding (`gpu let x = ...`, `gpu var x = ...`).
    Gpu,
}

/// The target device for a forall construct.
/// Determines which backend executes the parallel loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AcceleratorTarget {
    /// Device inferred from data residency in the loop body.
    Inferred,
    /// Explicit GPU target (guard against CPU-resident data).
    Gpu,
}

/// Represents a variable declaration
#[derive(Debug, Clone, Eq)]
pub struct VariableDeclaration {
    pub name: String,
    /// Where the name itself is written.
    ///
    /// The statement's own span opens at the keyword, which is one binding's
    /// worth of text away from the name when a report is about the name rather
    /// than the declaration. Empty for a declaration the compiler synthesized,
    /// which has no source text to point at.
    pub name_span: Span,
    pub typ: Option<Box<Expression>>,
    pub initializer: Option<Box<Expression>>,
    pub declaration_type: VariableDeclarationType,
    pub is_shared: bool,
    pub residency: BindingResidency,
    /// The bindings a parenthesised target destructures its tuple into, one
    /// per element and in order; empty for a binding of one name. A
    /// destructuring declaration's own `name` is its target as written,
    /// `(a, b)`, which no identifier can spell, and its parts carry neither a
    /// type nor a value of their own.
    pub parts: Vec<VariableDeclaration>,
}

impl VariableDeclaration {
    /// Whether this binding destructures a tuple into its `parts`.
    pub fn destructures(&self) -> bool {
        !self.parts.is_empty()
    }

    /// The lambda literal this is a `let` of, with the expression it is: the
    /// one function value the binding ever holds. `None` for a `var`, which
    /// another value may be assigned to, for any other initializer, and for a
    /// lambda declaring type parameters, which is no one function.
    pub fn let_bound_lambda(&self) -> Option<(&Expression, &LambdaData)> {
        if self.declaration_type != VariableDeclarationType::Immutable {
            return None;
        }
        let literal = self.initializer.as_deref()?;
        let ExpressionKind::Lambda(lambda) = &literal.node else {
            return None;
        };
        let is_generic = (lambda.generics.as_ref()).is_some_and(|generics| !generics.is_empty());
        (!is_generic).then_some((literal, lambda))
    }

    /// The names this binding introduces, with where each is written: its own
    /// name, or for a destructuring binding every name its parts bind, at any
    /// depth. `_` binds nothing and is left out of a destructuring.
    pub fn bound_names(&self) -> Vec<(&str, Span)> {
        if !self.destructures() {
            return vec![(self.name.as_str(), self.name_span)];
        }
        self.parts
            .iter()
            .flat_map(VariableDeclaration::bound_names)
            .filter(|(name, _)| *name != DISCARDED_PART)
            .collect()
    }
}

/// The name a destructuring part is given to bind nothing.
pub const DISCARDED_PART: &str = "_";

/// Equality and hashing ignore `name_span`, matching
/// [`crate::ast::common::Parameter`], where a node's source location is
/// metadata rather than part of its identity. This keeps a declaration built by
/// the AST factory (which has no source text, so no span) equal to the same
/// declaration produced by the parser.
impl PartialEq for VariableDeclaration {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.typ == other.typ
            && self.initializer == other.initializer
            && self.declaration_type == other.declaration_type
            && self.is_shared == other.is_shared
            && self.residency == other.residency
            && self.parts == other.parts
    }
}

impl Hash for VariableDeclaration {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        self.typ.hash(state);
        self.initializer.hash(state);
        self.declaration_type.hash(state);
        self.is_shared.hash(state);
        self.residency.hash(state);
        self.parts.hash(state);
    }
}

/// Represents a statement kind
#[derive(Debug, PartialEq, Clone, Eq, Hash)]
pub enum StatementKind {
    /// An empty statement (does nothing).
    Empty,

    /// A break statement (for loops).
    Break,

    /// A continue statement (for loops).
    Continue,

    /// A statement consisting of a single expression.
    Expression(Expression),

    /// A block of statements.
    Block(Vec<Statement>),

    /// A variable declaration.
    Variable(Vec<VariableDeclaration>, MemberVisibility),

    /// An if statement (or unless).
    If(
        Box<Expression>,
        Box<Statement>,
        Option<Box<Statement>>,
        IfStatementType,
    ),

    /// A while/until/do-while loop.
    While(Box<Expression>, Box<Statement>, WhileStatementType),

    /// A for loop.
    For(Vec<VariableDeclaration>, Box<Expression>, Box<Statement>),

    /// A parallel `forall` loop: `forall <vars> in <range>` or `gpu forall <vars> in <range>`.
    ///
    /// Lowered to a synthesized anonymous kernel plus the backend-appropriate
    /// terminator (GPU: `GpuLaunch`; CPU: nested sequential loops).
    /// The device field determines whether inference or explicit GPU is required.
    Forall {
        device: AcceleratorTarget,
        vars: Vec<VariableDeclaration>,
        iterable: Box<Expression>,
        body: Box<Statement>,
    },

    /// A GPU frame-step loop: `gpu frame <ident> in <range>`.
    ///
    /// One pass that writes at least one gpu buffer, run every frame for
    /// animations and simulations. Lowered to a synthesized kernel marked with
    /// `is_frame_step=true`.
    GpuFrame(Vec<VariableDeclaration>, Box<Expression>, Box<Statement>),

    /// A GPU frame block: `gpu frame { forall ..., forall ... }`.
    ///
    /// Multiple ordered passes where each pass is a `forall` loop. Each pass
    /// is a separate kernel dispatched sequentially on the GPU. Enables
    /// ping-pong buffering and multi-stage animations.
    GpuFrameBlock(Box<Statement>),

    /// A function declaration. Boxed to reduce enum size.
    FunctionDeclaration(Box<FunctionDeclarationData>),

    /// A return statement.
    Return(Option<Box<Expression>>),

    /// A use statement (import).
    Use(Box<Expression>, Option<Box<Expression>>),

    /// A type alias declaration.
    Type(Vec<Expression>, MemberVisibility),

    /// An enum declaration.
    /// (name, generics, variants, methods, visibility, attributes)
    Enum(
        Box<Expression>,
        Option<Vec<Expression>>,
        Vec<Expression>,
        Vec<Statement>,
        MemberVisibility,
        Vec<Attribute>,
    ),

    /// A struct declaration.
    /// (name, generics, fields, methods, visibility, traits)
    ///
    /// `traits` holds the `implements Trait, ...` list. A struct is a data type,
    /// so its traits are capability markers (e.g. `Accelerable`) rather than a
    /// dispatch base; the list mirrors the class trait list.
    Struct(
        Box<Expression>,
        Option<Vec<Expression>>,
        Vec<Expression>,
        Vec<Statement>,
        MemberVisibility,
        Vec<Expression>,
    ),

    /// A class declaration. Boxed to reduce enum size.
    Class(Box<ClassData>),

    /// A trait declaration.
    /// (name, generics, parent_traits, body, visibility, attributes)
    Trait(
        Box<Expression>,         // Trait name
        Option<Vec<Expression>>, // Generic type parameters
        Vec<Expression>,         // Parent traits (multiple, via extends)
        Vec<Statement>,          // Trait body (method signatures)
        MemberVisibility,        // Trait visibility
        Vec<Attribute>,          // Attributes written before the declaration
    ),

    /// A runtime function declaration (extern binding to a runtime library).
    /// These functions have no body and no modifiers, and are always private
    /// to their declaring scope. Type parameters of their own are inferred at
    /// each call, and an argument of one travels as the element it is.
    /// (runtime_kind, name, generics, params, return_type, attributes)
    RuntimeFunctionDeclaration(
        RuntimeKind,             // Which runtime this function lives in
        String,                  // Function name (e.g., "miri_rt_string_new")
        Option<Vec<Expression>>, // Type parameters of its own
        Vec<Parameter>,          // Parameters
        Option<Box<Expression>>, // Return type
        Vec<Attribute>,          // What the runtime does with each argument
    ),

    /// An intrinsic function declaration (compiler-implemented function).
    /// These functions have no body and are handled specially by the compiler.
    /// (name, generics, params, return_type, visibility)
    IntrinsicFunctionDeclaration(
        String,                  // Function name
        Option<Vec<Expression>>, // Generics
        Vec<Parameter>,          // Parameters
        Option<Box<Expression>>, // Return type
        MemberVisibility,        // Visibility
    ),
}

/// Represents a statement with trivia (leading and trailing comments).
#[derive(Debug, Clone, Eq)]
pub struct Statement {
    pub id: usize,
    pub node: StatementKind,
    pub span: Span,
    pub trivia: StatementTrivia,
}

impl PartialEq for Statement {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

impl Hash for Statement {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.node.hash(state);
    }
}

impl Default for Statement {
    fn default() -> Self {
        Statement {
            id: 0,
            node: StatementKind::Empty,
            span: Span::new(0, 0),
            trivia: Default::default(),
        }
    }
}
