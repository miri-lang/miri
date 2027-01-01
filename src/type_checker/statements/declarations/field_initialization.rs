// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Every field of a class is set before the instance is used.
//!
//! A field starts at the initializer it declares, and an optional one with
//! none starts at `None`. Every other field has no value until one is
//! assigned, so it must be: on every path through `init`, or, in a class no
//! `init` builds, by the constructor call. This module refuses the programs
//! that leave one out:
//!
//! - an `init` that ends or returns with a field unset;
//! - a field read, or written into, before it is set;
//! - `self` used for anything but its fields (a method call, an argument, a
//!   capture) while a field is unset, since whatever receives it may read the
//!   field;
//! - a `super.init(...)` made while a field of the class is unset, when a
//!   parent constructor uses `self` whole: it may reach an override of the
//!   class that reads the field;
//! - a class that inherits its constructor and declares a field that
//!   constructor does not know;
//! - a constructor call that leaves a field out, in a class with no `init`.
//!
//! The walk follows the order `init` runs in. A field counts as set where
//! every path reaching the point sets it, so a loop body that may not run
//! sets nothing for what follows, and a path that returns, or calls something
//! that never returns, leaves nothing to ask of what follows.

use std::collections::BTreeSet;

use super::class_def::ClassBodies;
use crate::ast::expression::{Expression, ExpressionKind};
use crate::ast::implicit_methods::INIT_METHOD_NAME;
use crate::ast::loop_exits::condition_never_stops;
use crate::ast::operator::AssignmentOp;
use crate::ast::pattern::MatchBranch;
use crate::ast::statement::{
    FunctionDeclarationData, Statement, StatementKind, VariableDeclaration, WhileStatementType,
    RECEIVER_PARAM_NAME,
};
use crate::ast::types::TypeKind;
use crate::diagnostics::DiagnosticCode;
use crate::error::diagnostic::RelatedNote;
use crate::error::syntax::Span;
use crate::type_checker::context::{class_ancestry, ClassDefinition, FieldInfo};
use crate::type_checker::TypeChecker;

/// Whether an instance whose `field` nothing has set yet has no value there:
/// the field declares no initializer and is no optional. A field whose type
/// did not resolve was already reported.
pub(crate) fn must_be_set(field: &FieldInfo) -> bool {
    field.initializer.is_none() && !matches!(field.ty.kind, TypeKind::Option(_) | TypeKind::Error)
}

/// The fields `class` itself declares that must be set.
fn own_required_fields(class: &ClassDefinition) -> impl Iterator<Item = &str> {
    (class.fields.iter())
        .filter(|(_, field)| must_be_set(field))
        .map(|(name, _)| name.as_str())
}

/// `items` as a sentence lists them: "a", "a and b", "a, b and c".
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// "the field 'a'", or "the fields 'a' and 'b'".
fn the_fields(fields: &BTreeSet<String>) -> String {
    let quoted: Vec<String> = fields.iter().map(|name| format!("'{name}'")).collect();
    let noun = if fields.len() == 1 { "field" } else { "fields" };
    format!("the {noun} {}", listed(&quoted))
}

/// The assignments that set `fields`, as the repair spells them.
fn assignments(fields: &BTreeSet<String>) -> String {
    let spelled: Vec<String> = (fields.iter())
        .map(|field| format!("`self.{field} = ...`"))
        .collect();
    listed(&spelled)
}

impl TypeChecker {
    /// Refuses every class among `classes`, one module's, whose fields are
    /// not all set before its instances are used. The classes' bodies are
    /// checked already, so each call that never returns is known.
    pub(crate) fn check_fields_are_set(&mut self, classes: &[&ClassBodies]) {
        let inits: Vec<(&ClassBodies, &FunctionDeclarationData, Span)> = (classes.iter())
            .filter_map(|class| class.constructor().map(|(decl, span)| (*class, decl, span)))
            .collect();
        for (class, decl, _) in &inits {
            if self
                .walk_init(class.name(), decl, BTreeSet::new())
                .uses_self
            {
                let name = class.name().to_string();
                self.fn_analysis.constructors_using_self.insert(name);
            }
        }
        for (class, decl, span) in inits {
            let unset = self.fields_init_must_set(class.name());
            let mut walk = self.walk_init(class.name(), decl, unset);
            walk.leave(span, Use::End);
            let faults = walk.faults;
            for fault in faults {
                self.report_unset_fields(class, fault);
            }
        }
        for class in classes {
            self.refuse_fields_an_inherited_init_leaves_unset(class);
        }
    }

    /// Walks the body of `decl`, the constructor of `class`, from a point
    /// where the fields `unset` have no value.
    fn walk_init(
        &self,
        class: &str,
        decl: &FunctionDeclarationData,
        unset: BTreeSet<String>,
    ) -> InitWalk<'_> {
        let mut walk = InitWalk {
            checker: self,
            class: class.to_string(),
            unset: Some(unset),
            loops: Vec::new(),
            closures: 0,
            passes: 0,
            uses_self: false,
            faults: Vec::new(),
        };
        if let Some(body) = decl.body.as_deref() {
            walk.statement(body);
        }
        walk
    }

    /// Every field an instance of `class` must have set when its own `init`
    /// ends: its own and each inherited one.
    fn fields_init_must_set(&self, class: &str) -> BTreeSet<String> {
        class_ancestry(class, self.type_definitions())
            .flat_map(|(_, def)| own_required_fields(def))
            .map(str::to_string)
            .collect()
    }

    /// The classes from the one whose `init` a constructor call of `class`'s
    /// parent runs, up to the root: the ones that `init` sets the fields of.
    /// Empty when no class above `class` declares an `init`.
    fn classes_super_init_sets(
        &self,
        class: &str,
    ) -> impl Iterator<Item = (&str, &ClassDefinition)> {
        class_ancestry(class, self.type_definitions())
            .skip(1)
            .skip_while(|(_, def)| !def.methods.contains_key(INIT_METHOD_NAME))
    }

    /// Refuses `class` when it declares no `init`, inherits one, and has a
    /// field that one does not set. An abstract class is never built, so the
    /// class that extends it answers for its fields.
    fn refuse_fields_an_inherited_init_leaves_unset(&mut self, class: &ClassBodies) {
        if class.constructor().is_some() || class.is_abstract() {
            return;
        }
        let Some((builder, _)) = self.classes_super_init_sets(class.name()).next() else {
            return;
        };
        let builder = builder.to_string();
        let unset: BTreeSet<String> = class_ancestry(class.name(), self.type_definitions())
            .take_while(|(_, def)| !def.methods.contains_key(INIT_METHOD_NAME))
            .flat_map(|(_, def)| own_required_fields(def))
            .map(str::to_string)
            .collect();
        if unset.is_empty() {
            return;
        }
        let declared = class.field_declarations();
        let span = (unset.iter())
            .find_map(|field| declared.get(field.as_str()).copied())
            .unwrap_or_else(|| class.name_span());
        self.report_error_with_help(
            DiagnosticCode::TypFieldNotSet,
            format!(
                "'{}' inherits its 'init' from '{}', which does not set {}",
                self.shown_class(class.name()),
                self.shown_class(&builder),
                the_fields(&unset),
            ),
            span,
            format!(
                "give the field a starting value where it is declared, or declare an 'init' in \
                 '{}' that calls `super.init(...)` and writes {}",
                self.shown_class(class.name()),
                assignments(&unset),
            ),
        );
    }

    /// Refuses the constructor call at `span`, of `class`, which no `init`
    /// builds, when it sets none of the fields `unset`.
    pub(crate) fn refuse_call_leaving_fields_out(
        &mut self,
        class: &str,
        unset: BTreeSet<String>,
        span: Span,
    ) {
        if unset.is_empty() {
            return;
        }
        let arguments: Vec<String> = unset
            .iter()
            .map(|field| format!("`{field}: ...`"))
            .collect();
        self.report_error_with_help(
            DiagnosticCode::TypFieldNotSet,
            format!(
                "This call of '{}' passes no value for {}",
                self.shown_class(class),
                the_fields(&unset),
            ),
            span,
            format!(
                "pass {} to the call, or give the field a starting value where it is declared",
                listed(&arguments),
            ),
        );
    }

    /// Reports one fault of the constructor of `class`.
    fn report_unset_fields(&mut self, class: &ClassBodies, fault: Fault) {
        let Fault { span, fields, used } = fault;
        let unset = the_fields(&fields);
        let set = assignments(&fields);
        let (message, help) = match used {
            Use::End => (
                format!("'init' can end without setting {unset}"),
                format!(
                    "write {set} on every path through 'init', or give the field a starting \
                     value where it is declared"
                ),
            ),
            Use::Return => (
                format!("'init' returns here without setting {unset}"),
                format!(
                    "write {set} before this 'return', or give the field a starting value where \
                     it is declared"
                ),
            ),
            Use::Read => (
                format!("'init' reads, before setting it, {unset}"),
                format!(
                    "write {set} before this line, or give the field a starting value where it \
                     is declared"
                ),
            ),
            Use::Whole => (
                format!("'self' is used here before 'init' has set {unset}"),
                format!(
                    "write {set} before this line: until every field is set, only the fields of \
                     'self' can be used"
                ),
            ),
            Use::ParentConstructor => (
                format!(
                    "'super.init' may call a method of '{}' before 'init' has set {unset}",
                    self.shown_class(class.name()),
                ),
                format!("write {set} before the call of `super.init`"),
            ),
        };
        let declared = class.field_declarations();
        let related = (fields.iter())
            .filter_map(|field| {
                let at = declared.get(field.as_str())?;
                Some(RelatedNote::at(format!("'{field}' is declared here"), *at))
            })
            .collect();
        self.report_error_with_related(
            DiagnosticCode::TypFieldNotSet,
            message,
            span,
            Some(help),
            related,
            None,
        );
    }

    /// `class` as the program writes it.
    fn shown_class(&self, class: &str) -> String {
        crate::type_checker::diagnostics::shown_type_name(class).to_string()
    }
}

/// What a constructor did while a field was unset.
enum Use {
    /// It ended.
    End,
    /// It returned.
    Return,
    /// It read the field, or wrote into what the field holds.
    Read,
    /// It used `self` for something other than one of its fields.
    Whole,
    /// It ran a parent constructor that uses `self` whole.
    ParentConstructor,
}

/// One use of an instance with the fields `fields` unset.
struct Fault {
    span: Span,
    fields: BTreeSet<String>,
    used: Use,
}

/// The fields with no value at a point of the body, or `None` where no path
/// reaches it.
type Unset = Option<BTreeSet<String>>;

/// What is unset where two paths meet: whatever either leaves unset.
fn joined(one: Unset, other: Unset) -> Unset {
    match (one, other) {
        (Some(mut one), Some(other)) => {
            one.extend(other);
            Some(one)
        }
        (one, None) => one,
        (None, other) => other,
    }
}

/// What the jumps out of one loop's body leave unset.
#[derive(Default)]
struct Jumps {
    breaks: Unset,
    continues: Unset,
}

/// A walk over the body of one constructor, in the order it runs.
struct InitWalk<'a> {
    checker: &'a TypeChecker,
    class: String,
    unset: Unset,
    loops: Vec<Jumps>,
    /// How many closures the walk is inside of. A closure's body runs when
    /// it is called, if ever: it sets no field, its `return` is not the
    /// constructor's, and it holds the whole instance once it names `self`.
    closures: usize,
    /// How many `forall` and `gpu frame` bodies the walk is inside of. A
    /// `return` in one ends its index's pass, not the constructor.
    passes: usize,
    /// Whether `self` is used for anything but its fields.
    uses_self: bool,
    faults: Vec<Fault>,
}

impl InitWalk<'_> {
    fn class_definition(&self) -> impl Iterator<Item = &ClassDefinition> {
        class_ancestry(&self.class, self.checker.type_definitions()).map(|(_, def)| def)
    }

    fn is_field(&self, name: &str) -> bool {
        self.class_definition()
            .any(|def| def.fields.iter().any(|(field, _)| field == name))
    }

    /// Whether `name` is a method of the class, and if so whether it is
    /// called on an instance.
    fn takes_the_instance(&self, name: &str) -> Option<bool> {
        self.class_definition()
            .find_map(|def| def.methods.get(name))
            .map(|method| !method.is_static)
    }

    /// Records the use `used` of the fields `fields` at `span`, and takes
    /// them as set from here on: one omission is one report.
    fn fault(&mut self, span: Span, fields: BTreeSet<String>, used: Use) {
        if fields.is_empty() {
            return;
        }
        if let Some(unset) = &mut self.unset {
            unset.retain(|field| !fields.contains(field));
        }
        self.faults.push(Fault { span, fields, used });
    }

    /// The constructor is left at `span`.
    fn leave(&mut self, span: Span, used: Use) {
        if let Some(fields) = self.unset.take() {
            self.fault(span, fields, used);
        }
    }

    /// `self` is used at `span` for something other than one of its fields.
    fn whole_self(&mut self, span: Span) {
        self.uses_self = true;
        if let Some(fields) = self.unset.clone() {
            self.fault(span, fields, Use::Whole);
        }
    }

    /// The field `name` of `self` is read at `span`.
    fn read_field(&mut self, name: &str, span: Span) {
        if self.closures > 0 {
            return self.whole_self(span);
        }
        let is_unset = (self.unset.as_ref()).is_some_and(|unset| unset.contains(name));
        if is_unset {
            self.fault(span, BTreeSet::from([name.to_string()]), Use::Read);
        }
    }

    /// Walks each of `paths` from here, and goes on where they meet.
    fn branches(&mut self, paths: &[&dyn Fn(&mut Self)]) {
        let before = self.unset.clone();
        let mut after = None;
        for path in paths {
            self.unset.clone_from(&before);
            path(self);
            after = joined(after, self.unset.take());
        }
        self.unset = after;
    }

    fn statements(&mut self, statements: &[Statement]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    fn statement(&mut self, stmt: &Statement) {
        match &stmt.node {
            StatementKind::Expression(expr) => self.expression(expr),
            StatementKind::Block(stmts) => self.statements(stmts),
            StatementKind::Variable(decls, _) => self.initializers(decls),
            StatementKind::If(cond, then_branch, else_branch, _) => {
                self.expression(cond);
                self.branches(&[&|walk| walk.statement(then_branch), &|walk| {
                    if let Some(branch) = else_branch {
                        walk.statement(branch);
                    }
                }]);
            }
            StatementKind::While(cond, body, form) => {
                self.conditional_loop(cond, body, form);
            }
            StatementKind::For(decls, iterable, body) => {
                self.initializers(decls);
                self.expression(iterable);
                self.body_that_may_not_run(body);
            }
            StatementKind::Forall { iterable, body, .. }
            | StatementKind::GpuFrame(_, iterable, body) => {
                self.expression(iterable);
                self.passes += 1;
                self.body_that_may_not_run(body);
                self.passes -= 1;
            }
            StatementKind::GpuFrameBlock(passes) => self.body_that_may_not_run(passes),
            StatementKind::FunctionDeclaration(decl) => {
                if let Some(body) = decl.body.as_deref() {
                    self.closure(body);
                }
            }
            StatementKind::Return(value) => {
                if let Some(value) = value {
                    self.expression(value);
                }
                if self.closures == 0 && self.passes == 0 {
                    self.leave(stmt.span, Use::Return);
                }
                self.unset = None;
            }
            StatementKind::Break => {
                let here = self.unset.take();
                if let Some(jumps) = self.loops.last_mut() {
                    jumps.breaks = joined(jumps.breaks.take(), here);
                }
            }
            StatementKind::Continue => {
                let here = self.unset.take();
                if let Some(jumps) = self.loops.last_mut() {
                    jumps.continues = joined(jumps.continues.take(), here);
                }
            }
            StatementKind::Empty
            | StatementKind::Use(..)
            | StatementKind::Type(..)
            | StatementKind::Enum(..)
            | StatementKind::Struct(..)
            | StatementKind::Class(_)
            | StatementKind::Trait(..)
            | StatementKind::RuntimeFunctionDeclaration(..)
            | StatementKind::IntrinsicFunctionDeclaration(..) => {}
        }
    }

    /// The body of a loop that may run no pass: it sets nothing for what
    /// follows the loop.
    fn body_that_may_not_run(&mut self, body: &Statement) {
        let before = self.unset.clone();
        self.loops.push(Jumps::default());
        self.statement(body);
        self.loops.pop();
        self.unset = before;
    }

    /// A loop of `form` testing `cond`. A later pass starts with no more
    /// unset than the first, so one walk of the body sees every fault.
    fn conditional_loop(&mut self, cond: &Expression, body: &Statement, form: &WhileStatementType) {
        let tests_first = match form {
            WhileStatementType::While | WhileStatementType::Until => true,
            WhileStatementType::Forever
            | WhileStatementType::DoWhile
            | WhileStatementType::DoUntil => false,
        };
        if tests_first {
            self.expression(cond);
        }
        let untested = self.unset.clone();
        self.loops.push(Jumps::default());
        self.statement(body);
        let jumps = self.loops.pop().unwrap_or_default();
        self.unset = joined(self.unset.take(), jumps.continues);
        if !tests_first {
            self.expression(cond);
        }
        let finished = if condition_never_stops(cond, form) {
            None
        } else if tests_first {
            untested
        } else {
            self.unset.take()
        };
        self.unset = joined(finished, jumps.breaks);
    }

    /// The body of a function written inside the constructor.
    fn closure(&mut self, body: &Statement) {
        let before = self.unset.clone();
        let loops = std::mem::take(&mut self.loops);
        self.closures += 1;
        let faults = self.faults.len();
        self.statement(body);
        self.closures -= 1;
        self.loops = loops;
        self.unset = before;
        // A fault found inside was reported; its fields count as set after it.
        if let (Some(unset), Some(found)) = (&mut self.unset, self.faults.get(faults..)) {
            unset.retain(|field| !found.iter().any(|fault| fault.fields.contains(field)));
        }
    }

    fn initializers(&mut self, decls: &[VariableDeclaration]) {
        for value in decls.iter().filter_map(|decl| decl.initializer.as_deref()) {
            self.expression(value);
        }
    }

    fn expressions<'e>(&mut self, exprs: impl IntoIterator<Item = &'e Expression>) {
        for expr in exprs {
            self.expression(expr);
        }
    }

    fn expression(&mut self, expr: &Expression) {
        match &expr.node {
            ExpressionKind::Identifier(name, _) => {
                if name == RECEIVER_PARAM_NAME {
                    self.whole_self(expr.span);
                }
            }
            ExpressionKind::Super => self.whole_self(expr.span),
            ExpressionKind::Member(object, member) => self.member(object, member, expr.span),
            ExpressionKind::Call(callee, args) => self.call(callee, args, expr.span),
            ExpressionKind::Assignment(target, op, value) => {
                self.expression(value);
                self.assignment(target.expression(), op);
            }
            ExpressionKind::Conditional(then_value, cond, else_value, _) => {
                self.expression(cond);
                self.branches(&[&|walk| walk.expression(then_value), &|walk| {
                    if let Some(value) = else_value {
                        walk.expression(value);
                    }
                }]);
            }
            ExpressionKind::Match(subject, arms) => self.match_arms(subject, arms),
            ExpressionKind::Logical(lhs, _, rhs) => {
                self.expression(lhs);
                self.branches(&[&|walk| walk.expression(rhs), &|_| {}]);
            }
            ExpressionKind::Lambda(lambda) => self.closure(&lambda.body),
            ExpressionKind::Block(stmts, tail) => {
                self.statements(stmts);
                self.expression(tail);
            }
            ExpressionKind::Binary(lhs, _, rhs) | ExpressionKind::Index(lhs, rhs) => {
                self.expressions([lhs.as_ref(), rhs.as_ref()]);
            }
            ExpressionKind::Unary(_, operand)
            | ExpressionKind::Guard(_, operand)
            | ExpressionKind::NamedArgument(_, operand)
            | ExpressionKind::Cast(operand, _) => self.expression(operand),
            ExpressionKind::Range(start, end, _) => {
                self.expressions(std::iter::once(start.as_ref()).chain(end.as_deref()));
            }
            ExpressionKind::EnumValue(_, parts)
            | ExpressionKind::List(parts)
            | ExpressionKind::Array(parts, _)
            | ExpressionKind::Tuple(parts)
            | ExpressionKind::Set(parts)
            | ExpressionKind::FormattedString(parts, _) => self.expressions(parts),
            ExpressionKind::Map(entries) => {
                self.expressions(entries.iter().flat_map(|(key, value)| [key, value]));
            }
            ExpressionKind::Literal(_)
            | ExpressionKind::ImportPath(..)
            | ExpressionKind::Type(..)
            | ExpressionKind::GenericType(..)
            | ExpressionKind::TypeDeclaration(..)
            | ExpressionKind::StructMember(..) => {}
        }
    }

    fn match_arms(&mut self, subject: &Expression, arms: &[MatchBranch]) {
        self.expression(subject);
        let before = self.unset.clone();
        let mut after = None;
        for arm in arms {
            self.unset.clone_from(&before);
            self.expressions(arm.guard.as_deref());
            self.statement(&arm.body);
            after = joined(after, self.unset.take());
        }
        self.unset = after;
    }

    /// `object.member`, outside of a call of it.
    fn member(&mut self, object: &Expression, member: &Expression, span: Span) {
        match own_member(object, member) {
            Some(field) if self.is_field(field) => self.read_field(field, span),
            Some(_) => self.whole_self(span),
            None => self.expression(object),
        }
    }

    /// The target of an assignment by `op`, its value walked already.
    fn assignment(&mut self, target: &Expression, op: &AssignmentOp) {
        let set = as_member(target)
            .and_then(|(object, member)| own_member(object, member))
            .filter(|name| self.closures == 0 && self.is_field(name));
        let Some(field) = set else {
            return self.expression(target);
        };
        match op {
            AssignmentOp::Assign => {
                if let Some(unset) = &mut self.unset {
                    unset.remove(field);
                }
            }
            AssignmentOp::AssignAdd
            | AssignmentOp::AssignSub
            | AssignmentOp::AssignMul
            | AssignmentOp::AssignDiv
            | AssignmentOp::AssignMod
            | AssignmentOp::AssignBitwiseAnd
            | AssignmentOp::AssignBitwiseOr
            | AssignmentOp::AssignBitwiseXor => self.read_field(field, target.span),
        }
    }

    fn call(&mut self, callee: &Expression, args: &[Expression], span: Span) {
        let member = as_member(callee);
        if let Some((object, member)) = member {
            if matches!(object.node, ExpressionKind::Super) {
                self.expressions(args);
                return if member_name(member) == Some(INIT_METHOD_NAME) {
                    self.parent_constructor(span)
                } else {
                    self.whole_self(span)
                };
            }
        }
        let method = member
            .and_then(|(object, member)| own_member(object, member))
            .and_then(|name| self.takes_the_instance(name));
        if method.is_none() {
            self.expression(callee);
        }
        self.expressions(args);
        if method == Some(true) {
            self.whole_self(span);
        }
        if self.checker.callee_never_returns(callee) {
            self.unset = None;
        }
    }

    /// `super.init(...)`: the fields it sets are the parents', and the ones
    /// the class declares must be set by then when a parent constructor may
    /// call an override that reads them.
    fn parent_constructor(&mut self, span: Span) {
        let mut sets = BTreeSet::new();
        let mut uses_self = false;
        for (name, def) in self.checker.classes_super_init_sets(&self.class) {
            sets.extend(own_required_fields(def).map(str::to_string));
            uses_self |= (self.checker.fn_analysis.constructors_using_self).contains(name);
        }
        self.uses_self |= uses_self;
        let Some(unset) = &mut self.unset else {
            return;
        };
        unset.retain(|field| !sets.contains(field));
        if uses_self {
            let left = unset.clone();
            self.fault(span, left, Use::ParentConstructor);
        }
    }
}

/// The object and the member of `expr`, when it is `object.member`.
fn as_member(expr: &Expression) -> Option<(&Expression, &Expression)> {
    if let ExpressionKind::Member(object, member) = &expr.node {
        Some((object, member))
    } else {
        None
    }
}

/// The name `member` spells after the `.`.
fn member_name(member: &Expression) -> Option<&str> {
    if let ExpressionKind::Identifier(name, _) = &member.node {
        Some(name)
    } else {
        None
    }
}

/// The member of `self` that `object.member` names, when `object` is `self`.
fn own_member<'e>(object: &Expression, member: &'e Expression) -> Option<&'e str> {
    let is_self =
        matches!(&object.node, ExpressionKind::Identifier(name, _) if name == RECEIVER_PARAM_NAME);
    member_name(member).filter(|_| is_self)
}

/// Each field a class body declares and where it is named, in order.
pub(super) fn declared_fields(body: &[Statement]) -> impl Iterator<Item = (&str, Span)> {
    (body.iter())
        .filter_map(|stmt| {
            if let StatementKind::Variable(decls, _) = &stmt.node {
                Some(decls)
            } else {
                None
            }
        })
        .flatten()
        .map(|decl| (decl.name.as_str(), decl.name_span))
}
