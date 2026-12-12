// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri::ast::statement::StatementKind;
use miri::ast::types::{Type, TypeKind};
use miri::error::syntax::Span;
use miri::mir::lowering::compilation_ids::CompilationIds;
use miri::mir::lowering::{lower_function_with_compilation_ids, new_shared_compilation_ids};
use miri::mir::symbol::InstantiationKey;
use miri::mir::{Body, ConstantTable, Rvalue, StatementKind as MirStatementKind};
use miri::pipeline::Pipeline;
use std::rc::Rc;

/// The key of a body lowered at no instantiation.
fn plain() -> InstantiationKey {
    InstantiationKey::default()
}

fn at(kind: TypeKind) -> InstantiationKey {
    InstantiationKey::of(&[Type::new(kind, Span::default())])
}

#[test]
fn assigns_sequential_indices_in_first_seen_order() {
    let mut namer = CompilationIds::default();
    // Large, non-contiguous AST ids stand in for the process-global counter.
    assert_eq!(namer.index_for(9001, &plain()), 0);
    assert_eq!(namer.index_for(42, &plain()), 1);
    assert_eq!(namer.index_for(500, &plain()), 2);
}

#[test]
fn same_ast_id_maps_to_same_index() {
    let mut namer = CompilationIds::default();
    let first = namer.index_for(7, &plain());
    assert_eq!(namer.index_for(99, &plain()), 1);
    // Re-querying an already-seen node returns its original index, not a new one.
    assert_eq!(namer.index_for(7, &plain()), first);
}

#[test]
fn fresh_namer_reproduces_indices_for_the_same_id_sequence() {
    // Two compilations see AST ids from different regions of the global
    // counter, but a fresh namer each time yields identical indices for the
    // same relative order of nodes.
    let mut first = CompilationIds::default();
    let a = [10, 20, 30].map(|id| first.index_for(id, &plain()));

    let mut second = CompilationIds::default();
    let b = [1010, 1020, 1030].map(|id| second.index_for(id, &plain()));

    assert_eq!(a, b);
    assert_eq!(a, [0, 1, 2]);
}

/// One node lowered under two instantiations is two kernels, which may emit
/// different WGSL; the same instantiation reaching it again is the same one.
#[test]
fn one_node_under_two_instantiations_takes_two_indices() {
    let mut namer = CompilationIds::default();
    let at_int = namer.index_for(7, &at(TypeKind::Int));
    let at_f32 = namer.index_for(7, &at(TypeKind::F32));
    assert_ne!(at_int, at_f32);
    assert_eq!(namer.index_for(7, &at(TypeKind::Int)), at_int);
    assert_eq!(namer.index_for(7, &plain()), 2);
}

/// `count` entries of the table these tests declare, each written by
/// `entry` from its index.
fn entries(count: usize, entry: impl Fn(usize) -> String) -> String {
    (0..count).map(entry).collect::<Vec<_>>().join(", ")
}

/// The functions `names` of `source`, each lowered on the host or as a body
/// running on a GPU, in order, sharing one compilation's identifiers.
fn lowered_sharing_ids(source: &str, names: &[(&str, bool)]) -> Vec<Body> {
    let result = Pipeline::new()
        .frontend(source)
        .expect("the program should type-check");
    let ids = new_shared_compilation_ids();
    (names.iter())
        .map(|&(name, on_gpu)| {
            let mut stmt = (result.ast.body.iter())
                .find(
                    |s| matches!(&s.node, StatementKind::FunctionDeclaration(f) if f.name == name),
                )
                .unwrap_or_else(|| panic!("no function `{name}`"))
                .clone();
            if let StatementKind::FunctionDeclaration(decl) = &mut stmt.node {
                decl.properties.is_gpu |= on_gpu;
            }
            lower_function_with_compilation_ids(
                &stmt,
                &result.type_checker,
                false,
                false,
                Rc::clone(&ids),
            )
            .expect("the function should lower")
            .body
        })
        .collect()
}

/// Every constant table `body` reads, in block order.
fn tables_read(body: &Body) -> Vec<Rc<ConstantTable>> {
    (body.basic_blocks.iter())
        .flat_map(|block| &block.statements)
        .filter_map(|statement| {
            let MirStatementKind::Assign(_, Rvalue::ConstantTable(table)) = &statement.kind else {
                return None;
            };
            Some(Rc::clone(table))
        })
        .collect()
}

#[test]
fn two_reads_of_one_const_array_share_one_table() {
    let source = format!(
        "const TABLE = [{}]\n\nfn main()\n    let a = TABLE[1] + TABLE[2]\n",
        entries(40, |index| index.to_string())
    );
    let bodies = lowered_sharing_ids(&source, &[("main", false)]);
    let tables = tables_read(&bodies[0]);
    assert_eq!(tables.len(), 2, "each read should be a table read");
    assert!(Rc::ptr_eq(&tables[0], &tables[1]));
}

/// A tuple is held as its bytes on the host, so the host reads a table of
/// tuples; a GPU body lays its values out in the shader backend and holds no
/// tuple as bytes, so the same const read there is built where it is read,
/// whichever body of the compilation read it first.
#[test]
fn a_gpu_body_never_reads_the_table_of_tuples_a_host_body_read_first() {
    let source = format!(
        "const PAIRS = [{}]\n\nfn pick(i int) int\n    PAIRS[i].0\n\nfn main()\n    let a = pick(3)\n",
        entries(40, |index| format!("({index}, {index}.5)"))
    );
    let bodies = lowered_sharing_ids(&source, &[("pick", false), ("pick", true)]);
    assert_eq!(tables_read(&bodies[0]).len(), 1, "the host reads a table");
    assert!(
        tables_read(&bodies[1]).is_empty(),
        "the GPU body should build the array where it reads it"
    );
}
