// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which vtable slots a program reads: only a slot a reached virtual call
//! reads, through a receiver the instance can stand behind, is filled.

use crate::type_checker::utils::type_checker_result;
use miri::ast::type_arguments::{TypeArgKind, TypeArgument};
use miri::ast::types::{Type, TypeKind};
use miri::diagnostics::DiagnosticCode;
use miri::error::lowering::{LoweringError, LoweringErrorKind};
use miri::error::syntax::Span;
use miri::mir::lowering::dispatch_symbols::VtableLayout;
use miri::mir::lowering::instantiation_limits::{
    DEPTH_THROUGH_TRAIT_HELP, MAX_INSTANCE_TYPE_DEPTH, MAX_VALUE_INSTANCES_PER_CLASS, VALUE_HELP,
};
use miri::mir::lowering::vtable_demand::{DemandTables, FilledSlot, VtableDemand};
use miri::mir::symbol::Symbol;
use miri::mir::{
    AggregateKind, BasicBlockData, Body, ExecutionModel, LocalDecl, Operand, Place, Rvalue,
    Statement, StatementKind, Terminator, TerminatorKind,
};
use miri::pipeline::PipelineResult;
use miri::type_checker::ModuleId;

const SOURCE: &str = "
trait Op<T>
    fn keep(a T, b T) T
    fn find(a T) T?
    fn size() int

class Impl<T> implements Op<T>
    fn keep(a T, b T) T
        return b
    fn find(a T) T?
        return Some(a)
    fn size() int
        return 1

class Wrap<T>
    v T
    fn init(v T)
        self.v = v

class Buf<T, Size> implements Op<T>
    fn keep(a T, b T) T
        return b
    fn find(a T) T?
        return Some(a)
    fn size() int
        return 1
";

fn span() -> Span {
    Span::new(0, 0)
}

/// The function the program declares as `name`; `main` is the entry point.
fn sym(name: &str) -> Symbol {
    Symbol::declared_function(&ModuleId::Program, name)
}

/// The link name of each of `symbols`, in order.
fn link_names(symbols: &[Symbol]) -> Vec<String> {
    symbols.iter().map(Symbol::link_name).collect()
}

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, span())
}

fn argument(kind: TypeKind) -> TypeArgument {
    TypeArgument {
        id: 0,
        span: span(),
        node: TypeArgKind::Type(Box::new(ty(kind)), false),
    }
}

/// `name<args>`, the arguments written as types.
fn generic(name: &str, args: Vec<TypeKind>) -> TypeKind {
    TypeKind::Custom(
        name.to_string(),
        Some(args.into_iter().map(argument).collect()),
    )
}

/// A body building one instance of each of `constructed`, naming each of
/// `calls`, and ending in a virtual call when `dispatch` gives its receiver's
/// type and the slot it reads.
struct BodySketch {
    constructed: Vec<TypeKind>,
    calls: Vec<&'static str>,
    dispatch: Option<(TypeKind, usize)>,
    type_params: Vec<&'static str>,
}

impl BodySketch {
    fn new() -> Self {
        Self {
            constructed: Vec::new(),
            calls: Vec::new(),
            dispatch: None,
            type_params: Vec::new(),
        }
    }

    fn constructs(mut self, kind: TypeKind) -> Self {
        self.constructed.push(kind);
        self
    }

    fn calls(mut self, symbol: &'static str) -> Self {
        self.calls.push(symbol);
        self
    }

    fn dispatches(mut self, receiver: TypeKind, slot: usize) -> Self {
        self.dispatch = Some((receiver, slot));
        self
    }

    fn with_parameter(mut self, name: &'static str) -> Self {
        self.type_params.push(name);
        self
    }

    fn body(self) -> Body {
        let mut body = Body::new(0, span(), ExecutionModel::Cpu);
        body.generics.type_params = self.type_params.iter().map(|p| p.to_string()).collect();
        let mut block = BasicBlockData::new(None);
        for kind in self.constructed {
            let local = body.new_local(LocalDecl::new(ty(kind.clone()), span()));
            block.statements.push(Statement {
                kind: StatementKind::Assign(
                    Place::new(local),
                    Rvalue::Aggregate(
                        AggregateKind::Class(ty(kind), miri::mir::FilledFields::All),
                        Vec::new(),
                    ),
                ),
                span: span(),
            });
        }
        for symbol in self.calls {
            let local = body.new_local(LocalDecl::new(ty(TypeKind::Int), span()));
            let callee = Operand::function(sym(symbol), span());
            block.statements.push(Statement {
                kind: StatementKind::Assign(Place::new(local), Rvalue::Use(callee)),
                span: span(),
            });
        }
        if let Some((receiver, slot)) = self.dispatch {
            let receiver_local = body.new_local(LocalDecl::new(ty(receiver), span()));
            let destination = body.new_local(LocalDecl::new(ty(TypeKind::Int), span()));
            block.terminator = Some(Terminator::new(
                TerminatorKind::VirtualCall {
                    vtable_slot: slot,
                    args: vec![Operand::Copy(Place::new(receiver_local))],
                    arg_modes: Vec::new(),
                    param_types: Vec::new(),
                    destination: Place::new(destination),
                    target: None,
                },
                span(),
            ));
        }
        body.basic_blocks.push(block);
        body
    }
}

struct Fixture {
    result: PipelineResult,
    layout: VtableLayout,
}

impl Fixture {
    fn new() -> Self {
        let result = type_checker_result(SOURCE);
        let layout = VtableLayout::of(result.type_checker.type_definitions());
        Self { result, layout }
    }

    fn tables(&self) -> DemandTables<'_> {
        DemandTables {
            type_checker: &self.result.type_checker,
            layout: &self.layout,
        }
    }

    /// The slot `method` of the fixture's `Op` trait takes.
    fn slot(&self, method: &str) -> usize {
        self.layout
            .slot("Op", method)
            .expect("a trait method takes a slot")
    }

    fn record(&self, demand: &mut VtableDemand, bodies: &[(Symbol, Body)]) {
        self.try_record(demand, bodies)
            .expect("the demand accepts every body recorded");
    }

    fn try_record(
        &self,
        demand: &mut VtableDemand,
        bodies: &[(Symbol, Body)],
    ) -> Result<(), LoweringError> {
        demand.record(
            bodies.iter().map(|(symbol, body)| (symbol, body)),
            self.tables(),
        )
    }
}

fn filled(demand: &VtableDemand, vtable: &str) -> Vec<FilledSlot> {
    demand.fills().slots(vtable).to_vec()
}

fn impl_at(kind: TypeKind) -> TypeKind {
    generic("Impl", vec![kind])
}

fn op_at(kind: TypeKind) -> TypeKind {
    generic("Op", vec![kind])
}

/// A slot the class declares that no reached call reads stays unfilled, and
/// the one a call reads names the instantiation's body.
#[test]
fn a_declared_slot_no_call_reads_stays_unfilled() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let main = BodySketch::new()
        .constructs(impl_at(TypeKind::String))
        .dispatches(op_at(TypeKind::String), keep)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("main"), main)]);
    assert_eq!(
        filled(&demand, "miri.Impl$String.$vtable"),
        vec![FilledSlot {
            slot: keep,
            method: "keep".to_string(),
            symbol: Symbol::method("Impl", &[ty(TypeKind::String)], "keep", &[]),
        }],
    );
    assert_eq!(
        link_names(&demand.take_named_slot_symbols()),
        vec!["miri.Impl$String.keep"]
    );
}

/// The instance and the call reading its slot can come from bodies recorded
/// apart; the slot is filled once both are, and recording nothing new after
/// that names nothing.
#[test]
fn a_slot_is_filled_once_its_instance_and_its_call_are_both_recorded() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let mut demand = VtableDemand::default();
    let builder = BodySketch::new().constructs(impl_at(TypeKind::Int)).body();
    fixture.record(&mut demand, &[(sym("build"), builder)]);
    assert!(demand.take_named_slot_symbols().is_empty());

    let caller = BodySketch::new()
        .dispatches(op_at(TypeKind::Int), keep)
        .body();
    fixture.record(&mut demand, &[(sym("call"), caller)]);
    let named = demand.take_named_slot_symbols();
    assert_eq!(link_names(&named), vec!["miri.Impl$int.keep"]);

    let callee = BodySketch::new().body();
    fixture.record(&mut demand, &[(named[0].clone(), callee)]);
    assert!(demand.take_named_slot_symbols().is_empty());
    assert_eq!(filled(&demand, "miri.Impl$int.$vtable").len(), 1);
}

/// A call through `Op<int>` fills the `int` instance's slot and leaves the
/// `String` instance's alone, though both answer `keep`.
#[test]
fn a_slot_is_filled_only_where_the_receiver_arguments_agree() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let main = BodySketch::new()
        .constructs(impl_at(TypeKind::String))
        .constructs(impl_at(TypeKind::Int))
        .dispatches(op_at(TypeKind::Int), keep)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("main"), main)]);
    assert_eq!(filled(&demand, "miri.Impl$int.$vtable").len(), 1);
    assert!(filled(&demand, "miri.Impl$String.$vtable").is_empty());
}

/// A receiver whose argument is still open can reach any instance.
#[test]
fn a_receiver_at_an_open_argument_reads_every_instance() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let main = BodySketch::new()
        .constructs(impl_at(TypeKind::String))
        .constructs(impl_at(TypeKind::Int))
        .dispatches(TypeKind::Custom("Op".to_string(), None), keep)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("main"), main)]);
    assert_eq!(filled(&demand, "miri.Impl$int.$vtable").len(), 1);
    assert_eq!(filled(&demand, "miri.Impl$String.$vtable").len(), 1);
}

/// A shared generic body builds its instance at an open argument; it counts
/// only once a reached body calls it.
#[test]
fn a_shared_generic_body_counts_only_once_reached() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let open_param = TypeKind::Custom("T".to_string(), None);
    let shared = BodySketch::new()
        .constructs(impl_at(open_param))
        .with_parameter("T")
        .body();
    let main = BodySketch::new()
        .dispatches(op_at(TypeKind::String), keep)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("make"), shared), (sym("main"), main)]);
    assert_eq!(demand.vtable_symbols().count(), 0);

    let caller = BodySketch::new().calls("make").body();
    fixture.record(&mut demand, &[(sym("run"), caller)]);
    assert_eq!(
        demand.vtable_symbols().collect::<Vec<_>>(),
        vec!["miri.Impl.$vtable"]
    );
    assert_eq!(
        link_names(&demand.take_named_slot_symbols()),
        vec!["miri.Impl.keep"]
    );
}

/// A body reached through `Impl<int>`'s slot that builds `Impl<Wrap<int>>`
/// grows past the instance it was reached through; the grown instance's slot
/// still names the body compiled for its own arguments, never the class's
/// shared one.
#[test]
fn an_instance_growing_past_the_one_it_was_reached_through_is_compiled_for_its_own_arguments() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let main = BodySketch::new()
        .constructs(impl_at(TypeKind::Int))
        .dispatches(op_at(TypeKind::Int), keep)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("main"), main)]);
    let named = demand.take_named_slot_symbols();
    assert_eq!(link_names(&named), vec!["miri.Impl$int.keep"]);

    let wrapped = generic("Wrap", vec![TypeKind::Int]);
    let body = BodySketch::new()
        .constructs(impl_at(wrapped.clone()))
        .dispatches(op_at(wrapped), keep)
        .body();
    fixture.record(&mut demand, &[(named[0].clone(), body)]);
    assert_eq!(
        link_names(&demand.take_named_slot_symbols()),
        vec!["miri.Impl$Wrap_int.keep"]
    );
    assert_eq!(
        filled(&demand, "miri.Impl$Wrap_int.$vtable")[0]
            .symbol
            .link_name(),
        "miri.Impl$Wrap_int.keep"
    );
}

/// `n` layers of `Wrap` around `int`.
fn wrapped_int(layers: usize) -> TypeKind {
    (0..layers).fold(TypeKind::Int, |inner, _| generic("Wrap", vec![inner]))
}

/// Record the body each slot the last round named, as the body the class's
/// `keep` compiles to at `Impl<Wrap^n<int>>`: it builds and calls the class
/// one `Wrap` deeper. Returns the first refusal, with the number of `Wrap`
/// layers the refused instance holds.
fn grow_until_refused(fixture: &Fixture, demand: &mut VtableDemand) -> (usize, LoweringError) {
    let keep = fixture.slot("keep");
    for layers in 1..64 {
        let named = demand.take_named_slot_symbols();
        assert_eq!(named.len(), 1, "one slot is named per level");
        let body = BodySketch::new()
            .constructs(impl_at(wrapped_int(layers)))
            .dispatches(op_at(wrapped_int(layers)), keep)
            .body();
        if let Err(error) = fixture.try_record(demand, &[(named[0].clone(), body)]) {
            return (layers, error);
        }
    }
    panic!("an instance growing on every level was never refused");
}

/// The message, help and notes of a coded refusal.
fn refusal_text(error: &LoweringError) -> (String, String, Vec<String>) {
    let LoweringErrorKind::Coded {
        code,
        message,
        help,
        notes,
    } = &error.kind
    else {
        panic!("expected a coded refusal, got {error:?}");
    };
    assert_eq!(*code, DiagnosticCode::MirPolymorphicRecursion);
    (
        message.clone(),
        help.clone().unwrap_or_default(),
        notes.clone(),
    )
}

/// A class built one `Wrap` deeper on every level is refused at the first
/// instance nesting past the depth bound — `Impl` and 32 `Wrap`s — and the
/// refusal names the chain of instances that led there, in the language's
/// own spelling.
#[test]
fn an_instance_growing_on_every_level_is_refused_past_the_depth_bound() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let main = BodySketch::new()
        .constructs(impl_at(TypeKind::Int))
        .dispatches(op_at(TypeKind::Int), keep)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("main"), main)]);
    let (layers, error) = grow_until_refused(&fixture, &mut demand);
    assert_eq!(layers, MAX_INSTANCE_TYPE_DEPTH);
    let (message, help, notes) = refusal_text(&error);
    assert_eq!(
        message,
        "instantiating `Impl<Wrap<Wrap<…>>>` nests its type argument 33 levels deep"
    );
    assert_eq!(help, DEPTH_THROUGH_TRAIT_HELP);
    assert_eq!(
        notes,
        vec!["each call to `Impl.keep` builds `Impl` at a larger type: \
             Impl<int> → Impl<Wrap<int>> → Impl<Wrap<Wrap<int>>> → …"
            .to_string()]
    );
}

/// The depth bound is a property of the instance alone: one built straight
/// from a root is refused past it, and accepted at it, with no chain behind
/// either.
#[test]
fn the_depth_bound_holds_of_an_instance_built_from_a_root() {
    let fixture = Fixture::new();
    let at_the_bound = BodySketch::new()
        .constructs(impl_at(wrapped_int(MAX_INSTANCE_TYPE_DEPTH - 1)))
        .body();
    fixture.record(&mut VtableDemand::default(), &[(sym("main"), at_the_bound)]);

    let past_the_bound = BodySketch::new()
        .constructs(impl_at(wrapped_int(MAX_INSTANCE_TYPE_DEPTH)))
        .body();
    let error = fixture
        .try_record(
            &mut VtableDemand::default(),
            &[(sym("main"), past_the_bound)],
        )
        .expect_err("an instance past the depth bound is refused");
    let (message, _, notes) = refusal_text(&error);
    assert!(message.contains("33 levels deep"), "{message}");
    assert!(notes.is_empty(), "{notes:?}");
}

/// `Buf<int, size>`, the size written as a value argument.
fn buf_at(size: i128) -> TypeKind {
    TypeKind::Custom(
        "Buf".to_string(),
        Some(vec![
            argument(TypeKind::Int),
            miri::ast::type_arguments::value_argument(size),
        ]),
    )
}

/// A root building one class at `sizes`, each its own instantiation.
fn building_bufs(sizes: impl Iterator<Item = i128>) -> Body {
    sizes
        .fold(BodySketch::new(), |sketch, size| {
            sketch.constructs(buf_at(size))
        })
        .body()
}

/// One class may be built at as many value arguments as the bound allows,
/// and no more; the refusal names the parameter the values are for.
#[test]
fn a_class_built_at_more_values_than_the_bound_is_refused() {
    let fixture = Fixture::new();
    let bound = MAX_VALUE_INSTANCES_PER_CLASS as i128;
    let within = building_bufs(1..=bound);
    fixture.record(&mut VtableDemand::default(), &[(sym("main"), within)]);

    let past = building_bufs(1..=bound + 1);
    let error = fixture
        .try_record(&mut VtableDemand::default(), &[(sym("main"), past)])
        .expect_err("a class past the value bound is refused");
    let (message, help, _) = refusal_text(&error);
    assert_eq!(
        message,
        "instantiating `Buf<int, 257>`: `Buf` needs more than 256 instantiations of `Size`"
    );
    assert_eq!(help, VALUE_HELP);
}

/// Whether a class passes the value bound depends on the set of values it is
/// built at, never on the order they are reached in: the same set, reached
/// largest first and across several bodies, is refused all the same.
#[test]
fn the_value_bound_does_not_depend_on_the_order_values_are_reached() {
    let fixture = Fixture::new();
    let bound = MAX_VALUE_INSTANCES_PER_CLASS as i128;
    let mut demand = VtableDemand::default();
    let first = building_bufs((bound / 2 + 1..=bound + 1).rev());
    fixture.record(&mut demand, &[(sym("main"), first)]);
    let again = building_bufs((bound / 2 + 1..=bound + 1).rev());
    let rest = building_bufs((1..=bound / 2).rev());
    let error = fixture
        .try_record(&mut demand, &[(sym("helper"), again), (sym("other"), rest)])
        .expect_err("the same set of values is refused in any order");
    let (message, _, _) = refusal_text(&error);
    assert!(message.contains("needs more than 256"), "{message}");
}

/// The same instance built from a root, where nothing it grows past was
/// reached, is compiled for its own arguments.
#[test]
fn an_instance_built_from_a_root_is_compiled_for_its_own_arguments() {
    let fixture = Fixture::new();
    let keep = fixture.slot("keep");
    let wrapped = generic("Wrap", vec![TypeKind::Int]);
    let main = BodySketch::new()
        .constructs(impl_at(wrapped.clone()))
        .dispatches(op_at(wrapped), keep)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("main"), main)]);
    assert_eq!(
        link_names(&demand.take_named_slot_symbols()),
        vec!["miri.Impl$Wrap_int.keep"]
    );
}

/// A bare vtable's slot names the body shared by every instantiation, which
/// lays an optional of the class's parameter out as a box. A caller reaching
/// that slot through a receiver at a reference type reads the result as the
/// pointer itself, so filling such a slot is refused rather than miscompiled.
#[test]
fn a_bare_vtable_slot_handing_back_an_optional_of_its_parameter_is_refused() {
    let fixture = Fixture::new();
    let find = fixture.slot("find");
    let open_param = TypeKind::Custom("T".to_string(), None);
    let shared = BodySketch::new()
        .constructs(impl_at(open_param))
        .with_parameter("T")
        .body();
    let main = BodySketch::new()
        .dispatches(op_at(TypeKind::String), find)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("make"), shared), (sym("main"), main)]);
    let caller = BodySketch::new().calls("make").body();
    let refusal = fixture
        .try_record(&mut demand, &[(sym("run"), caller)])
        .expect_err("a shared body cannot answer an optional of its parameter");
    let text = refusal.to_string();
    assert!(text.contains("find"), "{text}");
    assert!(text.contains("miri.Impl.$vtable"), "{text}");
}

/// The same slot of an instance spelled at its arguments names the body
/// compiled for them, which lays the optional out as its callers do.
#[test]
fn a_spelled_vtable_slot_handing_back_an_optional_of_its_parameter_is_filled() {
    let fixture = Fixture::new();
    let find = fixture.slot("find");
    let main = BodySketch::new()
        .constructs(impl_at(TypeKind::String))
        .dispatches(op_at(TypeKind::String), find)
        .body();
    let mut demand = VtableDemand::default();
    fixture.record(&mut demand, &[(sym("main"), main)]);
    assert_eq!(
        link_names(&demand.take_named_slot_symbols()),
        vec!["miri.Impl$String.find"]
    );
}

mod unlowered_fills {
    //! A filled slot must name a body lowering compiled, or a method withheld
    //! at its instance whose slot keeps the runtime trap.

    use miri::mir::lowering::vtable_demand::{FilledSlot, VtableFills};
    use miri::mir::symbol::Symbol;
    use miri::type_checker::ModuleId;
    use std::collections::HashSet;

    fn filled_with(symbol: &Symbol) -> VtableFills {
        let slot = FilledSlot {
            slot: 0,
            method: "take".to_string(),
            symbol: symbol.clone(),
        };
        [("vtable.Box".to_string(), vec![slot])]
            .into_iter()
            .collect()
    }

    #[test]
    fn a_slot_filled_with_a_body_never_lowered_is_found() {
        let missing = Symbol::declared_function(&ModuleId::Program, "never_lowered");
        let fills = filled_with(&missing);
        let found = fills.unlowered_fill(|_| false, &HashSet::new());
        assert_eq!(
            found.map(|(vtable, slot)| (vtable, slot.symbol.clone())),
            Some(("vtable.Box", missing))
        );
    }

    #[test]
    fn a_slot_filled_with_a_lowered_or_withheld_body_is_not_found() {
        let lowered = Symbol::declared_function(&ModuleId::Program, "lowered");
        let fills = filled_with(&lowered);
        assert!(fills
            .unlowered_fill(|symbol| symbol == &lowered, &HashSet::new())
            .is_none());
        let withheld = HashSet::from([lowered.clone()]);
        assert!(fills.unlowered_fill(|_| false, &withheld).is_none());
    }
}
