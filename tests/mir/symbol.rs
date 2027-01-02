// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{runtime_callee, runtime_callee_stating};
use miri::ast::type_arguments::type_argument;
use miri::ast::types::{Type, TypeKind};
use miri::diagnostics::DiagnosticCode;
use miri::error::syntax::Span;
use miri::mir::body::DeviceHandleId;
use miri::mir::symbol::{
    Claim, ClaimRefusal, ClosureKind, ConstantTablePart, GpuKernelKind, KernelDatum, Namespace,
    StringLiteralPart, Symbol, SymbolCollision, SymbolTable, ThunkKind, TrampolineArgument,
    TrampolineShape, TrampolineWord,
};
use miri::type_checker::{DeclaredFunction, ModuleId};

mod structural;

fn ty(kind: TypeKind) -> Type {
    Type::new(kind, Span::default())
}

/// The module a `use` loads as `path`.
fn module(path: &str) -> ModuleId {
    ModuleId::Imported(path.split('.').map(str::to_string).collect())
}

fn list_of(element: TypeKind) -> Type {
    ty(TypeKind::List(Box::new(type_argument(ty(element)))))
}

#[test]
fn a_function_without_arguments_is_its_name_under_the_root() {
    assert_eq!(
        Symbol::function(&ModuleId::Program, "pick", &[]).link_name(),
        "miri.pick"
    );
}

#[test]
fn a_generic_function_appends_each_argument_token() {
    let symbol = Symbol::function(
        &ModuleId::Program,
        "pick",
        &[ty(TypeKind::Int), ty(TypeKind::String)],
    );
    assert_eq!(symbol.link_name(), "miri.pick$int$String");
}

#[test]
fn a_method_is_a_segment_of_its_owner() {
    assert_eq!(
        Symbol::method("Point", &[], "norm", &[]).link_name(),
        "miri.Point.norm"
    );
}

#[test]
fn owner_and_method_arguments_follow_their_own_names() {
    let symbol = Symbol::method(
        "Base",
        &[list_of(TypeKind::String)],
        "map",
        &[ty(TypeKind::Int)],
    );
    assert_eq!(symbol.link_name(), "miri.Base$List_String.map$int");
}

#[test]
fn a_vtable_is_a_marker_segment_of_its_instantiation() {
    assert_eq!(
        Symbol::vtable("Shape", &[]).link_name(),
        "miri.Shape.$vtable"
    );
    assert_eq!(
        Symbol::vtable("Box", &[ty(TypeKind::Int)]).link_name(),
        "miri.Box$int.$vtable"
    );
}

#[test]
fn a_lambda_is_named_by_its_expression_id_and_context() {
    assert_eq!(
        Symbol::closure(ClosureKind::Lambda, 42, &[]).link_name(),
        "miri.$lambda42"
    );
    assert_eq!(
        Symbol::closure(ClosureKind::Lambda, 42, &[ty(TypeKind::Int)]).link_name(),
        "miri.$lambda42$int"
    );
}

#[test]
fn a_function_reference_thunk_names_its_target() {
    let kind = ClosureKind::FunctionReference("miri.double".to_string());
    assert_eq!(
        Symbol::closure(kind, 7, &[]).link_name(),
        "miri.$fnref7.miri.double"
    );
}

#[test]
fn a_nested_function_names_its_declaration() {
    let kind = ClosureKind::NestedFunction("helper".to_string());
    assert_eq!(
        Symbol::closure(kind, 9, &[ty(TypeKind::String)]).link_name(),
        "miri.$nested9$String.helper"
    );
}

/// The function `name` the statement `statement` declares in a body of
/// `module`.
fn declared_in_body(module: ModuleId, name: &str, statement: usize) -> Symbol {
    declared_in_body_at(module, name, statement, &[])
}

/// The same, where that body is lowered at the types `context`.
fn declared_in_body_at(module: ModuleId, name: &str, statement: usize, context: &[Type]) -> Symbol {
    let function = DeclaredFunction {
        module,
        name: name.to_string(),
        nested: Some(statement),
    };
    Symbol::declared(&function, context)
}

#[test]
fn a_function_a_body_declares_names_its_declaring_statement() {
    let half = declared_in_body(ModuleId::Program, "half", 12);
    assert_eq!(half.link_name(), "miri.$decl12.half");
    assert_eq!(half.wgsl_name(), "m__n12_half");
    assert!(half.is_plain_function());
    let imported = declared_in_body(module("local.shapes"), "half", 12);
    assert_eq!(imported.link_name(), "miri$local$shapes.$decl12.half");
}

/// A body lowered once per instantiation has a function it declares lowered
/// with each, under a name of its own.
#[test]
fn a_function_a_body_declares_is_named_by_the_types_the_body_is_lowered_at() {
    let at = |kind| declared_in_body_at(ModuleId::Program, "half", 12, &[ty(kind)]);
    assert_eq!(at(TypeKind::Int).link_name(), "miri.$decl12.half$int");
    assert_eq!(at(TypeKind::Int).wgsl_name(), "m__n12_half__int");
    assert_ne!(at(TypeKind::Int), at(TypeKind::F32));
}

#[test]
fn a_function_a_body_declares_is_not_the_top_level_function_of_its_name() {
    let top_level = DeclaredFunction {
        module: ModuleId::Program,
        name: "half".to_string(),
        nested: None,
    };
    let top_level = Symbol::declared(&top_level, &[]);
    assert_eq!(
        top_level,
        Symbol::declared_function(&ModuleId::Program, "half")
    );
    let nested = [
        declared_in_body(ModuleId::Program, "half", 12),
        declared_in_body(ModuleId::Program, "half", 13),
    ];
    let closure = Symbol::closure(ClosureKind::NestedFunction("half".to_string()), 12, &[]);
    let mut link_names: Vec<String> = (nested.iter().chain([&top_level, &closure]))
        .map(Symbol::link_name)
        .collect();
    let mut wgsl_names: Vec<String> = (nested.iter().chain([&top_level]))
        .map(Symbol::wgsl_name)
        .collect();
    for names in [&mut link_names, &mut wgsl_names] {
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count, "{names:?}");
    }
}

#[test]
fn a_residency_segment_lists_each_position_and_handle() {
    let symbol = Symbol::function(&ModuleId::Program, "scale", &[])
        .with_residency(&[(0, DeviceHandleId(1)), (2, DeviceHandleId(5))]);
    assert_eq!(symbol.link_name(), "miri.$gpu$p0h1$p2h5.scale");
}

#[test]
fn an_empty_residency_adds_no_segment() {
    let symbol = Symbol::closure(ClosureKind::Lambda, 3, &[]).with_residency(&[]);
    assert_eq!(symbol.link_name(), "miri.$lambda3");
}

#[test]
fn a_residency_segment_precedes_the_closure_it_specializes() {
    let symbol = Symbol::closure(ClosureKind::Lambda, 3, &[ty(TypeKind::Int)])
        .with_residency(&[(1, DeviceHandleId(2))]);
    assert_eq!(symbol.link_name(), "miri.$gpu$p1h2.$lambda3$int");
}

#[test]
fn gpu_kernels_are_numbered_per_construct() {
    let forall = Symbol::gpu_kernel(GpuKernelKind::Forall, 0);
    let reduce = Symbol::gpu_kernel(GpuKernelKind::Reduce, 4);
    assert_eq!(forall.link_name(), "miri_gpu_forall_0");
    assert_eq!(reduce.link_name(), "miri_gpu_reduce_4");
}

#[test]
fn a_gpu_kernel_entry_point_is_spelled_as_it_is_linked() {
    let kernel = Symbol::gpu_kernel(GpuKernelKind::Forall, 2);
    assert_eq!(kernel.wgsl_name(), kernel.link_name());
}

#[test]
fn a_wgsl_name_joins_the_parts_of_a_symbol_with_underscores() {
    assert_eq!(
        Symbol::function(&ModuleId::Program, "pick", &[ty(TypeKind::Int)]).wgsl_name(),
        "pick__int"
    );
    assert_eq!(
        Symbol::function(&ModuleId::Program, "soup", &[]).wgsl_name(),
        "soup"
    );
    assert_eq!(
        Symbol::method(
            "Base",
            &[list_of(TypeKind::String)],
            "map",
            &[ty(TypeKind::Int)]
        )
        .wgsl_name(),
        "m__t4Base3map__List_String__int"
    );
    assert_eq!(
        Symbol::function(&ModuleId::Program, "scale", &[])
            .with_residency(&[(0, DeviceHandleId(1)), (2, DeviceHandleId(5))])
            .wgsl_name(),
        "scale__gpu_p0h1_p2h5"
    );
}

#[test]
fn a_declared_function_named_main_is_the_entry_point() {
    assert_eq!(
        Symbol::declared_function(&ModuleId::Program, "main"),
        Symbol::entry()
    );
    assert_eq!(
        Symbol::declared_function(&ModuleId::Program, "pick"),
        Symbol::function(&ModuleId::Program, "pick", &[])
    );
}

#[test]
fn a_module_function_names_its_module_in_the_root() {
    assert_eq!(
        Symbol::function(&module("local.m.a"), "helper", &[]).link_name(),
        "miri$local$m$a.helper"
    );
    assert_eq!(
        Symbol::function(&module("system.math"), "pick", &[ty(TypeKind::Int)]).link_name(),
        "miri$system$math.pick$int"
    );
}

#[test]
fn a_residency_segment_follows_a_module_root() {
    let symbol = Symbol::function(&module("local.gpu"), "scale", &[])
        .with_residency(&[(0, DeviceHandleId(1))]);
    assert_eq!(symbol.link_name(), "miri$local$gpu.$gpu$p0h1.scale");
}

#[test]
fn only_the_program_s_own_main_is_the_entry_point() {
    let module_main = Symbol::declared_function(&module("local.tool"), "main");
    assert_ne!(module_main, Symbol::entry());
    assert_eq!(module_main.link_name(), "miri$local$tool.main");
}

#[test]
fn a_module_function_s_wgsl_name_carries_its_module_path() {
    assert_eq!(
        Symbol::function(&module("local.m.a"), "pick", &[ty(TypeKind::Int)]).wgsl_name(),
        "m__5local1m1a_pick__int"
    );
    assert_eq!(
        Symbol::function(&module("system.math"), "lattice_unit", &[]).wgsl_name(),
        "m__6system4math_lattice_unit"
    );
    assert_eq!(
        Symbol::function(&module("local.m.a"), "scale", &[])
            .with_residency(&[(0, DeviceHandleId(1))])
            .wgsl_name(),
        "m__5local1m1a_scale__gpu_p0h1"
    );
}

#[test]
fn a_program_function_keeps_its_name_as_its_wgsl_name() {
    for name in ["helper", "m_helper", "m_", "main2", "_m_x", "a_b_c"] {
        assert_eq!(
            Symbol::function(&ModuleId::Program, name, &[]).wgsl_name(),
            name
        );
    }
}

#[test]
fn a_program_function_named_with_a_reserved_prefix_has_its_wgsl_name_escaped() {
    for (name, spelling) in [
        ("__h", "m__0___h"),
        ("__", "m__0___"),
        ("___x", "m__0____x"),
        ("_m__x", "m__0__m__x"),
        ("mm__x", "m__0_mm__x"),
        ("pick__int", "m__0_pick__int"),
    ] {
        assert_eq!(
            Symbol::function(&ModuleId::Program, name, &[]).wgsl_name(),
            spelling
        );
    }
}

#[test]
fn a_program_function_named_like_a_module_function_s_wgsl_name_is_escaped() {
    let module_function = Symbol::function(&module("system.math"), "lattice_unit", &[]);
    let program_function = Symbol::function(&ModuleId::Program, &module_function.wgsl_name(), &[]);
    assert_eq!(
        program_function.wgsl_name(),
        "m__0_m__6system4math_lattice_unit"
    );
    assert_ne!(program_function.wgsl_name(), module_function.wgsl_name());
}

/// Every pairing of a declaring module and a name spells its own WGSL name:
/// the program's functions against every module's, names beginning `m__` or
/// `__` (escaped or not), and module paths whose identifiers could be regrouped
/// across the boundary with the name if they were not length-prefixed.
#[test]
fn distinct_functions_without_arguments_have_distinct_wgsl_names() {
    let modules = [
        ModuleId::Program,
        module("local.a"),
        module("local.b"),
        module("local.ab"),
        module("local.a.b"),
        module("local.a_b"),
        module("local.a1"),
        module("local.a.b_c"),
        module("local.a.b.c"),
        module("system.math"),
        module("m__0"),
    ];
    let names = [
        "helper",
        "b_helper",
        "c_helper",
        "b_c_helper",
        "1a_helper",
        "m__",
        "m__0_helper",
        "m__5local1a_helper",
        "m__5local1a1b_helper",
        "m__6system4math_lattice_unit",
        "lattice_unit",
        "__h",
        "__",
        "___x",
        "m__0___h",
    ];
    let mut owners: std::collections::HashMap<String, (usize, &str)> =
        std::collections::HashMap::new();
    for (index, module) in modules.iter().enumerate() {
        for name in names {
            let spelling = Symbol::function(module, name, &[]).wgsl_name();
            assert!(!spelling.starts_with("__"), "{spelling} begins with `__`");
            if let Some(previous) = owners.insert(spelling.clone(), (index, name)) {
                panic!(
                    "{spelling} spells both {previous:?} and {:?}",
                    (index, name)
                );
            }
        }
    }
    assert_eq!(owners.len(), modules.len() * names.len());
}

#[test]
fn a_module_function_is_written_under_its_module_path() {
    let symbol = Symbol::function(&module("local.m.a"), "pick", &[ty(TypeKind::Int)]);
    assert_eq!(symbol.written().to_string(), "`local.m.a.pick<int>`");
    assert_eq!(
        Symbol::function(&ModuleId::Program, "pick", &[])
            .written()
            .to_string(),
        "`pick`"
    );
}

#[test]
fn functions_of_one_name_in_different_modules_are_distinct() {
    let pairs = [
        (
            Symbol::function(&ModuleId::Program, "helper", &[]),
            Symbol::function(&module("local.a"), "helper", &[]),
        ),
        (
            Symbol::function(&module("local.a"), "helper", &[]),
            Symbol::function(&module("local.b"), "helper", &[]),
        ),
        (
            Symbol::function(&module("a"), "b", &[]),
            Symbol::method("a", &[], "b", &[]),
        ),
        (
            Symbol::function(&module("a.b"), "c", &[]),
            Symbol::function(&module("a"), "b", &[]),
        ),
    ];
    for (first, second) in pairs {
        assert_ne!(first, second);
        assert_ne!(first.link_name(), second.link_name());
    }
}

#[test]
fn runtime_symbols_and_the_entry_point_are_verbatim() {
    let runtime = Symbol::runtime(runtime_callee("miri_rt_list_new"));
    assert_eq!(runtime.link_name(), "miri_rt_list_new");
    assert!(runtime.is_runtime());
    assert_eq!(Symbol::entry().link_name(), "main");
    assert!(!Symbol::entry().is_runtime());
    assert!(!Symbol::function(&ModuleId::Program, "miri_rt_list_new", &[]).is_runtime());
}

#[test]
fn symbols_whose_identifiers_run_together_spell_distinct_names() {
    let pairs = [
        (
            Symbol::method("A_b", &[], "c", &[]),
            Symbol::method("A", &[], "b_c", &[]),
        ),
        (
            Symbol::function(&ModuleId::Program, "pick", &[ty(TypeKind::Int)]),
            Symbol::function(&ModuleId::Program, "pick__int", &[]),
        ),
        (
            Symbol::method("Pick", &[], "_int", &[]),
            Symbol::function(&ModuleId::Program, "Pick", &[ty(TypeKind::Int)]),
        ),
        (
            Symbol::type_thunk(ThunkKind::Drop, "W", &[ty(TypeKind::Int)]),
            Symbol::type_thunk(ThunkKind::Drop, "W__int", &[]),
        ),
        (
            Symbol::type_thunk(ThunkKind::Drop, "Point", &[]),
            Symbol::function(&ModuleId::Program, "__drop_Point", &[]),
        ),
    ];
    for (first, second) in pairs {
        assert_ne!(first, second);
        assert_ne!(first.link_name(), second.link_name());
    }
}

#[test]
fn symbols_display_as_their_link_name() {
    let symbol = Symbol::function(&ModuleId::Program, "pick", &[ty(TypeKind::Int)]);
    assert_eq!(symbol.to_string(), symbol.link_name());
}

#[test]
fn a_type_thunk_is_a_marker_segment_of_the_type_and_its_arguments() {
    assert_eq!(
        Symbol::type_thunk(ThunkKind::Drop, "Box", &[]).link_name(),
        "miri.Box.$drop"
    );
    assert_eq!(
        Symbol::type_thunk(ThunkKind::Decref, "Box", &[ty(TypeKind::String)]).link_name(),
        "miri.Box$String.$decref"
    );
    assert_eq!(
        Symbol::type_thunk(ThunkKind::Clone, "Point", &[]).link_name(),
        "miri.Point.$clone"
    );
    assert_eq!(
        Symbol::type_thunk(ThunkKind::Compare, "Box", &[ty(TypeKind::Int)]).link_name(),
        "miri.Box$int.$compare"
    );
    assert_eq!(
        Symbol::type_thunk(ThunkKind::Equals, "Point", &[]).link_name(),
        "miri.Point.$equals"
    );
}

#[test]
fn a_structural_thunk_ends_in_the_encoding_of_its_structure() {
    assert_eq!(
        Symbol::structural_thunk(ThunkKind::Decref, ".T2_int_String").link_name(),
        "miri.$decref..T2_int_String"
    );
}

#[test]
fn an_environment_thunk_follows_the_closure_it_belongs_to() {
    let closure = Symbol::closure(ClosureKind::Lambda, 7, std::iter::empty::<&Type>());
    assert_eq!(
        Symbol::environment_thunk(ThunkKind::Drop, &closure).link_name(),
        "miri.$lambda7.$drop"
    );
}

#[test]
fn closures_differing_only_in_residency_have_distinct_environment_thunks() {
    let host = Symbol::closure(ClosureKind::Lambda, 7, std::iter::empty::<&Type>());
    let device = host.clone().with_residency(&[(0, DeviceHandleId(1))]);
    let host_drop = Symbol::environment_thunk(ThunkKind::Drop, &host).link_name();
    let device_drop = Symbol::environment_thunk(ThunkKind::Drop, &device).link_name();
    assert_eq!(device_drop, "miri.$gpu$p0h1.$lambda7.$drop");
    assert_ne!(host_drop, device_drop);
}

#[test]
fn kernel_data_are_named_by_the_kernel_entry_point() {
    let kernel = Symbol::gpu_kernel(GpuKernelKind::Forall, 0).wgsl_name();
    assert_eq!(
        Symbol::kernel_datum(&kernel, KernelDatum::Wgsl).link_name(),
        "__miri_kernel_miri_gpu_forall_0_wgsl"
    );
    assert_eq!(
        Symbol::kernel_datum(&kernel, KernelDatum::Name).link_name(),
        "__miri_kernel_miri_gpu_forall_0_name"
    );
}

#[test]
fn string_literal_data_are_numbered_per_module() {
    assert_eq!(
        Symbol::string_literal(3, StringLiteralPart::Bytes).link_name(),
        ".miri_str_3_bytes"
    );
    assert_eq!(
        Symbol::string_literal(3, StringLiteralPart::Object).link_name(),
        ".miri_str_3_struct"
    );
}

#[test]
fn constant_table_data_are_numbered_per_module() {
    assert_eq!(
        Symbol::constant_table(2, ConstantTablePart::Header).link_name(),
        ".miri_table_2_header"
    );
    assert_eq!(
        Symbol::constant_table(2, ConstantTablePart::Elements).link_name(),
        ".miri_table_2_elements"
    );
    assert_ne!(
        Symbol::constant_table(2, ConstantTablePart::Header),
        Symbol::string_literal(2, StringLiteralPart::Object)
    );
}

#[test]
fn thunks_of_different_kinds_or_types_are_distinct_values() {
    let drop_box = Symbol::type_thunk(ThunkKind::Drop, "Box", &[]);
    assert_ne!(drop_box, Symbol::type_thunk(ThunkKind::Decref, "Box", &[]));
    assert_ne!(
        drop_box,
        Symbol::type_thunk(ThunkKind::Drop, "Box", &[ty(TypeKind::Int)])
    );
    assert_ne!(
        Symbol::type_thunk(ThunkKind::Drop, "Box__int", &[]),
        Symbol::type_thunk(ThunkKind::Drop, "Box", &[ty(TypeKind::Int)])
    );
}

#[test]
fn a_frame_pass_kernel_is_numbered_by_its_statement_and_pass() {
    assert_eq!(
        Symbol::gpu_kernel(GpuKernelKind::FramePass { pass: 2 }, 5).link_name(),
        "miri_gpu_for_5_2"
    );
}

#[test]
fn claiming_a_symbol_for_the_first_time_is_new() {
    let mut table = SymbolTable::default();
    assert_eq!(
        table.claim(&Symbol::method("A", &[], "b_c", &[])),
        Ok(Claim::New)
    );
}

#[test]
fn claiming_a_symbol_again_finds_it_already_lowered() {
    let mut table = SymbolTable::default();
    let symbol = Symbol::function(&ModuleId::Program, "pick", &[ty(TypeKind::Int)]);
    assert_eq!(table.claim(&symbol), Ok(Claim::New));
    assert_eq!(table.claim(&symbol), Ok(Claim::AlreadyLowered));
    assert!(table.is_claimed(&symbol));
}

#[test]
fn a_distinct_symbol_spelling_a_claimed_link_name_collides() {
    let mut table = SymbolTable::default();
    // No identifier contains `.`, so only a name built outside the grammar
    // can spell another symbol's name; the table refuses it all the same.
    let existing = Symbol::method("A", &[], "b", &[]);
    let incoming = Symbol::function(&ModuleId::Program, "A.b", &[]);
    assert_eq!(table.claim(&existing), Ok(Claim::New));
    assert_eq!(
        table.claim(&incoming),
        Err(Box::new(ClaimRefusal::Collision(SymbolCollision {
            existing: existing.clone(),
            incoming: incoming.clone(),
            name: "miri.A.b".to_string(),
            namespace: Namespace::Link,
        })))
    );
    assert!(table.is_claimed(&existing));
    assert!(!table.is_claimed(&incoming));
}

#[test]
fn a_collision_names_both_definitions_as_the_source_writes_them() {
    let mut table = SymbolTable::default();
    table
        .claim(&Symbol::function(&ModuleId::Program, "pick$int", &[]))
        .expect("first claim is new");
    let refusal = table
        .claim(&Symbol::function(
            &ModuleId::Program,
            "pick",
            &[ty(TypeKind::Int)],
        ))
        .expect_err("a second definition of `miri.pick$int` collides");
    let ClaimRefusal::Collision(collision) = *refusal else {
        panic!("expected a collision, got {refusal:?}");
    };
    assert_eq!(
        collision.to_string(),
        "`pick$int` and `pick<int>` compile to the same symbol `miri.pick$int`"
    );
}

/// The refusal of a collision carries the collision's code, names both
/// definitions and asks for one of them to be renamed.
#[test]
fn a_collision_is_refused_with_the_symbol_collision_code() {
    let collision = SymbolCollision {
        existing: Symbol::method("A", &[], "b_c", &[]),
        incoming: Symbol::method("A_b", &[], "c", &[]),
        name: "A_b_c".to_string(),
        namespace: Namespace::Wgsl,
    };
    let properties = collision.refusal(Span::new(3, 9)).kind.properties();
    assert_eq!(properties.code, DiagnosticCode::MirSymbolCollision);
    assert_eq!(properties.code.to_string(), "MER_MIR_018");
    assert_eq!(
        properties.message.as_deref(),
        Some(
            "`A.b_c` and `A_b.c` are both reached from GPU code, \
             where both are declared as `A_b_c`"
        )
    );
    assert_eq!(
        properties.help.as_deref(),
        Some("rename one of the two definitions so that their compiled names differ")
    );
}

/// Two symbols whose link names differ can still share a WGSL spelling: a
/// program function may be named exactly like a kernel the compiler makes. A
/// table keyed on that spelling refuses the second.
#[test]
fn a_wgsl_table_refuses_two_symbols_sharing_a_wgsl_name() {
    let mut table = SymbolTable::new(Namespace::Wgsl);
    let existing = Symbol::gpu_kernel(GpuKernelKind::Forall, 0);
    let incoming = Symbol::function(&ModuleId::Program, &existing.wgsl_name(), &[]);
    assert_ne!(existing.link_name(), incoming.link_name());
    assert_eq!(table.claim(&existing), Ok(Claim::New));
    assert_eq!(
        table.claim(&incoming),
        Err(Box::new(ClaimRefusal::Collision(SymbolCollision {
            name: existing.wgsl_name(),
            existing,
            incoming,
            namespace: Namespace::Wgsl,
        })))
    );
}

/// A method is spelled by its owner and its name, each length-prefixed, after
/// a prefix no function spelling has: methods that differ only in where an
/// underscore falls between owner and name spell apart, and an owner
/// beginning with the prefix WGSL reserves does not make the spelling begin
/// with it.
#[test]
fn a_method_s_wgsl_name_is_injective_and_never_reserved() {
    let a_b_c = Symbol::method("A", &[], "b_c", &[]).wgsl_name();
    let a_b_dot_c = Symbol::method("A_b", &[], "c", &[]).wgsl_name();
    assert_eq!(a_b_c, "m__t1A3b_c");
    assert_eq!(a_b_dot_c, "m__t3A_b1c");
    assert_eq!(
        Symbol::method("__X", &[], "m", &[]).wgsl_name(),
        "m__t3__X1m"
    );
    assert_ne!(
        Symbol::method("P", &[], "norm", &[]).wgsl_name(),
        Symbol::function(&ModuleId::Program, "m__tP4norm", &[]).wgsl_name()
    );
}

/// A generic function's argument tokens follow the first `__` of its
/// spelling, so a program function whose own name holds `__` is escaped, and
/// an imported one's name is length-prefixed: neither reads as an
/// instantiation.
#[test]
fn a_function_named_like_an_instantiation_has_its_own_wgsl_name() {
    let pick_int = Symbol::function(&ModuleId::Program, "pick", &[ty(TypeKind::Int)]);
    let pick_escaped = Symbol::function(&ModuleId::Program, "pick__int", &[]);
    assert_eq!(pick_int.wgsl_name(), "pick__int");
    assert_eq!(pick_escaped.wgsl_name(), "m__0_pick__int");
    let util = module("local.util");
    let imported_pick_int = Symbol::function(&util, "pick", &[ty(TypeKind::Int)]);
    let imported_pick_prefixed = Symbol::function(&util, "pick__int", &[]);
    assert_eq!(imported_pick_int.wgsl_name(), "m__5local4util_pick__int");
    assert_eq!(
        imported_pick_prefixed.wgsl_name(),
        "m__5local4util_9pick__int"
    );
}

/// `Option<Option<…<leaf>…>>` nested `depth` levels deep.
fn nested_options(depth: usize, leaf: TypeKind) -> Type {
    (0..depth).fold(ty(leaf), |inner, _| ty(TypeKind::Option(Box::new(inner))))
}

/// Every type nested past the depth types are named to spells alike, so a
/// symbol built from one stands for all of them: it is refused on every
/// claim, never found already lowered.
#[test]
fn a_symbol_with_an_unnameable_argument_is_never_claimed() {
    let strings = Symbol::function(
        &ModuleId::Program,
        "keep",
        &[nested_options(70, TypeKind::String)],
    );
    let ints = Symbol::function(
        &ModuleId::Program,
        "keep",
        &[nested_options(70, TypeKind::Int)],
    );
    assert_eq!(strings, ints);
    assert!(strings.has_an_unnameable_argument());
    let mut table = SymbolTable::default();
    for _ in 0..2 {
        assert_eq!(
            table.claim(&strings),
            Err(Box::new(ClaimRefusal::Unnameable(strings.clone())))
        );
    }
    assert!(!table.is_claimed(&strings));
}

/// The refusal of an unnameable symbol carries the instantiation code and
/// shows the argument it has no name for as `…`.
#[test]
fn an_unnameable_symbol_is_refused_with_the_instantiation_code() {
    let symbol = Symbol::method("W", &[nested_options(70, TypeKind::Int)], "get", &[]);
    let refusal = ClaimRefusal::Unnameable(symbol);
    let properties = refusal.refusal(Span::new(0, 0)).kind.properties();
    assert_eq!(
        properties.code,
        DiagnosticCode::MirInvalidInstantiationArgument
    );
    assert_eq!(
        properties.message.as_deref(),
        Some("`W<…>.get` has a type argument with no name the compiler can compile a body at")
    );
}

#[test]
fn a_nameable_symbol_has_no_unnameable_argument() {
    assert!(!Symbol::function(
        &ModuleId::Program,
        "keep",
        &[nested_options(3, TypeKind::Int)]
    )
    .has_an_unnameable_argument());
    assert!(!Symbol::entry().has_an_unnameable_argument());
}

#[test]
fn a_method_symbol_answers_which_method_of_its_owner_it_is() {
    let at_int = [ty(TypeKind::Int)];
    let symbol = Symbol::method("Box", &at_int, "get", &[]);
    assert_eq!(symbol.method_of("Box", &at_int), Some("get"));
    assert_eq!(symbol.method_of("Box", &[]), None);
    assert_eq!(symbol.method_of("Bo", &at_int), None);
    assert_eq!(
        Symbol::function(&ModuleId::Program, "Box_get", &at_int).method_of("Box", &at_int),
        None
    );
}

/// Every identifier of up to `max_len` characters drawn from `alphabet`.
fn identifiers(alphabet: &[char], max_len: usize) -> Vec<String> {
    let mut all = Vec::new();
    let mut frontier = vec![String::new()];
    for _ in 0..max_len {
        frontier = frontier
            .iter()
            .flat_map(|prefix| {
                alphabet.iter().map(move |c| {
                    let mut next = prefix.clone();
                    next.push(*c);
                    next
                })
            })
            .collect();
        all.extend(frontier.iter().cloned());
    }
    all.retain(|name| !name.starts_with(|c: char| c.is_ascii_digit()));
    all
}

/// Every module a `use` can load by a path of one or two segments drawn
/// from `names`.
fn module_paths(names: &[String]) -> Vec<ModuleId> {
    let short: Vec<&String> = names.iter().filter(|name| name.len() <= 2).collect();
    let single = short.iter().map(|name| vec![(*name).clone()]);
    let double = short
        .iter()
        .filter(|name| name.len() == 1)
        .flat_map(|first| {
            short
                .iter()
                .filter(|name| name.len() == 1)
                .map(|second| vec![(*first).clone(), (*second).clone()])
        });
    single.chain(double).map(ModuleId::Imported).collect()
}

/// Every function `modules` can declare under `names`, at each of
/// `argument_lists`, with and without gpu residency — including a module
/// whose path ends in the name of a function or of a type with methods.
fn module_functions_named_from(
    modules: &[ModuleId],
    names: &[String],
    argument_lists: &[Vec<Type>],
) -> Vec<Symbol> {
    let functions = modules.iter().flat_map(|module| {
        names.iter().flat_map(move |name| {
            argument_lists
                .iter()
                .map(move |args| Symbol::function(module, name, args))
        })
    });
    let entries = modules
        .iter()
        .map(|module| Symbol::declared_function(module, "main"));
    with_and_without_residency(functions.chain(entries))
}

/// Every symbol a program can name from `names` and `argument_lists`.
fn symbols_named_from(names: &[String], argument_lists: &[Vec<Type>]) -> Vec<Symbol> {
    let mut symbols = vec![Symbol::entry()];
    for name in names {
        symbols.push(Symbol::runtime(runtime_callee_stating(name, Vec::new())));
        for args in argument_lists {
            symbols.push(Symbol::function(&ModuleId::Program, name, args));
            symbols.push(Symbol::vtable(name, args));
            symbols.push(Symbol::type_thunk(ThunkKind::Drop, name, args));
            symbols.push(Symbol::type_thunk(ThunkKind::Decref, name, args));
            let target = Symbol::function(&ModuleId::Program, name, args).link_name();
            let closures = [
                Symbol::closure(ClosureKind::NestedFunction(name.clone()), 1, args),
                Symbol::closure(ClosureKind::FunctionReference(target), 1, &[]),
            ];
            symbols.extend(with_and_without_residency(
                std::iter::once(Symbol::function(&ModuleId::Program, name, args)).chain(closures),
            ));
        }
    }
    for id in [1, 11, 111] {
        for args in argument_lists {
            let lambdas =
                with_and_without_residency([Symbol::closure(ClosureKind::Lambda, id, args)]);
            let environments: Vec<Symbol> = (lambdas.iter())
                .map(|closure| Symbol::environment_thunk(ThunkKind::Drop, closure))
                .collect();
            symbols.extend(lambdas);
            symbols.extend(environments);
        }
    }
    let owners = names.iter().filter(|name| name.len() <= 3);
    for owner in owners {
        for method in names.iter().filter(|name| name.len() <= 3) {
            for args in argument_lists {
                symbols.extend(with_and_without_residency([
                    Symbol::method(owner, args, method, &[]),
                    Symbol::method(owner, &[], method, args),
                ]));
            }
        }
    }
    symbols
}

/// Each of `symbols`, then each again specialized for one and for two
/// gpu-resident buffers.
fn with_and_without_residency(symbols: impl IntoIterator<Item = Symbol>) -> Vec<Symbol> {
    let residencies: [&[(usize, DeviceHandleId)]; 2] = [
        &[(0, DeviceHandleId(1))],
        &[(0, DeviceHandleId(1)), (1, DeviceHandleId(11))],
    ];
    symbols
        .into_iter()
        .flat_map(|symbol| {
            let specialized = residencies.map(|residency| symbol.clone().with_residency(residency));
            std::iter::once(symbol).chain(specialized)
        })
        .collect()
}

/// A bounded regression sweep backing the injectivity argument in the
/// module documentation of `miri::mir::symbol`: every symbol built from short
/// identifiers over an alphabet of letters, digits and underscores — alone,
/// as methods and closures, as functions of the program or of a module, with
/// and without gpu residency — spells a link name no other one does. It cannot prove the grammar injective; it keeps a
/// change that breaks it from going unnoticed.
#[test]
fn distinct_symbols_never_spell_one_link_name() {
    let names = identifiers(&['a', '_', 'A', '1'], 4);
    let argument_lists = vec![
        Vec::new(),
        vec![ty(TypeKind::Int)],
        vec![ty(TypeKind::Int), ty(TypeKind::String)],
        vec![list_of(TypeKind::String)],
        vec![ty(TypeKind::Custom("a_A".to_string(), None))],
    ];
    let mut symbols = symbols_named_from(&names, &argument_lists);
    symbols.extend(module_functions_named_from(
        &module_paths(&names),
        &names,
        &argument_lists,
    ));
    let mut seen: std::collections::HashMap<String, Symbol> = std::collections::HashMap::new();
    for symbol in symbols {
        let link_name = symbol.link_name();
        if let Some(earlier) = seen.get(&link_name) {
            assert_eq!(earlier, &symbol, "two symbols spell `{link_name}`");
        }
        let is_foreign = symbol.is_runtime() || symbol == Symbol::entry();
        assert_eq!(
            link_name.contains('.'),
            !is_foreign,
            "`{link_name}`: only a runtime or entry symbol may be spelled without a `.`"
        );
        seen.insert(link_name, symbol);
    }
}

/// The declaration that claims a symbol's definition holds it; claiming it
/// again from that declaration finds its body lowered.
#[test]
fn a_definition_claimed_twice_by_one_declaration_is_already_lowered() {
    let symbol = Symbol::function(&ModuleId::Program, "helper", &[]);
    let mut table = SymbolTable::default();
    assert_eq!(
        table.claim_definition(&symbol, 7, Span::new(0, 0)),
        Ok(true)
    );
    assert_eq!(
        table.claim_definition(&symbol, 7, Span::new(0, 0)),
        Ok(false)
    );
}

/// A symbol claimed with no declaration recorded holds a body some other
/// path lowered; a declaration claiming its definition afterwards would be a
/// second body for it, so that is refused rather than dropped.
#[test]
fn a_definition_claimed_over_a_claim_without_one_is_refused() {
    let symbol = Symbol::function(&ModuleId::Program, "helper", &[]);
    let mut table = SymbolTable::default();
    assert_eq!(table.claim_at(&symbol, Span::new(0, 0)), Ok(true));
    let refusal = table
        .claim_definition(&symbol, 7, Span::new(0, 0))
        .expect_err("a definition over a claim without one is refused");
    assert_eq!(
        refusal.kind.properties().code,
        DiagnosticCode::MirSymbolCollision
    );
}

/// The identity of a type the module `local.k.a` keeps private.
const PRIVATE_HELPER: &str = "local.k.a.Helper";

#[test]
fn a_method_of_a_module_private_type_carries_the_module_in_its_root() {
    assert_eq!(
        Symbol::method(PRIVATE_HELPER, &[], "v", &[]).link_name(),
        "miri$local$k$a.Helper.v"
    );
    assert_eq!(
        Symbol::vtable(PRIVATE_HELPER, &[]).link_name(),
        "miri$local$k$a.Helper.$vtable"
    );
    assert_eq!(
        Symbol::type_thunk(ThunkKind::Drop, PRIVATE_HELPER, &[]).link_name(),
        "miri$local$k$a.Helper.$drop"
    );
}

#[test]
fn private_types_of_one_name_in_two_modules_link_apart() {
    let names = [PRIVATE_HELPER, "local.k.b.Helper", "Helper"]
        .map(|owner| Symbol::method(owner, &[], "v", &[]).link_name());
    assert_ne!(names[0], names[1]);
    assert_ne!(names[0], names[2]);
    assert_ne!(names[1], names[2]);
}

#[test]
fn a_method_of_a_module_private_type_is_no_function_of_the_module() {
    let function = Symbol::function(&module("local.k.a"), "Helper", &[]).link_name();
    let method = Symbol::method(PRIVATE_HELPER, &[], "v", &[]).link_name();
    assert_eq!(function, "miri$local$k$a.Helper");
    assert_ne!(function, method);
}

#[test]
fn a_module_private_type_argument_spells_no_separator_inside_its_token() {
    let helper = ty(TypeKind::Custom(PRIVATE_HELPER.to_string(), None));
    let symbol = Symbol::method("List", &[helper], "push", &[]);
    assert_eq!(symbol.link_name(), "miri.List$4q_local_k_a_Helper.push");
}

#[test]
fn a_wgsl_name_of_a_module_private_owner_is_identifier_only() {
    let names = [
        Symbol::method(PRIVATE_HELPER, &[], "v", &[]).wgsl_name(),
        Symbol::vtable(PRIVATE_HELPER, &[]).wgsl_name(),
        Symbol::type_thunk(ThunkKind::Drop, PRIVATE_HELPER, &[]).wgsl_name(),
    ];
    for name in names {
        assert!(
            name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
            "{name} is not an identifier"
        );
    }
}

#[test]
fn a_wgsl_name_of_a_module_private_owner_method_has_its_own_mark() {
    assert_eq!(
        Symbol::method(PRIVATE_HELPER, &[], "v", &[]).wgsl_name(),
        "m__q19_4q_local_k_a_Helper1v"
    );
    assert_ne!(
        Symbol::method(PRIVATE_HELPER, &[], "v", &[]).wgsl_name(),
        Symbol::method("Helper", &[], "v", &[]).wgsl_name()
    );
}

/// The two spellings a callee is emitted and called under, pinned for one
/// symbol of each kind a call names: a change to either breaks every object
/// file and WGSL module already built against it.
#[test]
fn the_link_and_wgsl_names_of_each_callee_kind_are_pinned() {
    let pinned = [
        (
            Symbol::function(&ModuleId::Program, "pick", &[ty(TypeKind::Int)]),
            "miri.pick$int",
            "pick__int",
        ),
        (
            Symbol::function(&module("system.math"), "lattice_unit", &[]),
            "miri$system$math.lattice_unit",
            "m__6system4math_lattice_unit",
        ),
        (
            Symbol::runtime(runtime_callee("miri_rt_list_new")),
            "miri_rt_list_new",
            "miri_rt_list_new",
        ),
        (
            Symbol::method("Point", &[], "norm", &[]),
            "miri.Point.norm",
            "m__t5Point4norm",
        ),
        (
            Symbol::gpu_kernel(GpuKernelKind::Forall, 0),
            "miri_gpu_forall_0",
            "miri_gpu_forall_0",
        ),
    ];
    for (symbol, link_name, wgsl_name) in pinned {
        assert_eq!(symbol.link_name(), link_name);
        assert_eq!(symbol.wgsl_name(), wgsl_name, "{link_name}");
    }
}

/// Only a runtime function has a C name.
#[test]
fn only_a_runtime_function_has_a_runtime_name() {
    assert_eq!(
        Symbol::runtime(runtime_callee("miri_rt_list_new")).runtime_name(),
        Some("miri_rt_list_new")
    );
    assert_eq!(
        Symbol::function(&ModuleId::Program, "miri_rt_list_new", &[]).runtime_name(),
        None
    );
    assert_eq!(Symbol::entry().runtime_name(), None);
}

/// A trampoline taking `arguments` and storing `result`.
fn trampoline(arguments: &[TrampolineArgument], result: Option<TrampolineWord>) -> Symbol {
    Symbol::closure_trampoline(TrampolineShape {
        arguments: arguments.to_vec(),
        result,
    })
}

#[test]
fn a_trampoline_spells_each_argument_and_its_result_after_its_marker() {
    let words = [
        (TrampolineWord::I8, "i8"),
        (TrampolineWord::I16, "i16"),
        (TrampolineWord::I32, "i32"),
        (TrampolineWord::I64, "i64"),
        (TrampolineWord::I128, "i128"),
        (TrampolineWord::F32, "f32"),
        (TrampolineWord::F64, "f64"),
        (TrampolineWord::Pointer, "ptr"),
    ];
    for (word, token) in words {
        let symbol = trampoline(
            &[TrampolineArgument::Word(word), TrampolineArgument::Address],
            Some(word),
        );
        assert_eq!(
            symbol.link_name(),
            format!("miri.$trampoline${token}$addr.{token}")
        );
    }
    assert_eq!(trampoline(&[], None).link_name(), "miri.$trampoline.void");
}

#[test]
fn trampolines_of_different_shapes_never_share_a_link_name() {
    use TrampolineArgument::{Address, Word};
    use TrampolineWord::{Pointer, I64};
    let shapes = [
        trampoline(&[], None),
        trampoline(&[], Some(Pointer)),
        trampoline(&[Address], None),
        trampoline(&[Address], Some(Pointer)),
        trampoline(&[Address, Address], Some(Pointer)),
        trampoline(&[Word(Pointer), Word(Pointer)], Some(Pointer)),
        trampoline(&[Word(I64), Word(Pointer)], Some(Pointer)),
        trampoline(&[Word(Pointer), Word(I64)], Some(Pointer)),
        trampoline(&[Word(Pointer)], Some(I64)),
    ];
    let names: std::collections::HashSet<String> = shapes.iter().map(Symbol::link_name).collect();
    assert_eq!(names.len(), shapes.len(), "{names:?}");
    let mut table = SymbolTable::default();
    for symbol in &shapes {
        assert_eq!(table.claim(symbol), Ok(Claim::New));
    }
}

#[test]
fn a_trampoline_symbol_gives_back_its_shape_and_no_other_symbol_has_one() {
    let shape = TrampolineShape {
        arguments: vec![TrampolineArgument::Address],
        result: Some(TrampolineWord::Pointer),
    };
    let symbol = Symbol::closure_trampoline(shape.clone());
    assert_eq!(symbol.trampoline_shape(), Some(&shape));
    assert!(!symbol.is_runtime());
    assert_eq!(symbol.runtime_name(), None);
    assert_eq!(
        Symbol::runtime(runtime_callee("miri_rt_list_sort_by")).trampoline_shape(),
        None
    );
    assert_eq!(
        symbol.written().to_string(),
        "the closure trampoline `(addr) -> ptr`"
    );
}

#[test]
fn a_trampoline_s_identifier_spelling_starts_with_the_module_prefix_and_its_mark() {
    let symbol = trampoline(
        &[
            TrampolineArgument::Word(TrampolineWord::I32),
            TrampolineArgument::Address,
        ],
        Some(TrampolineWord::Pointer),
    );
    assert_eq!(symbol.wgsl_name(), "m__c_i32_addr__ptr");
}
