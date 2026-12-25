// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Constant tables: the value of a `const` array, laid out once in read-only
//! data as an array object whose count marks it immortal.
//!
//! A read of a table is its object's address, past the count word, as a
//! string literal's is: no allocation and no runtime call. Nothing writes the
//! object — a retain, a release and a write each find the count immortal and
//! leave it, and a write goes to a copy — so it is defined read-only.
//!
//! The header is the one [`abi::array_table_header`] lays out, holding the
//! slot width an index reads ([`array_slot_size`]) and the order kind, and
//! relocated to the elements and to every callback
//! [`FunctionTranslator::element_callbacks`] plans for the element type, so a
//! copy of a table carries what a copy of the same array built at run time
//! carries. Each element is written at the type the table declares, never at
//! the type of the literal it holds: a number at its scalar width,
//! little-endian; a string and a nested table as the address of their own
//! immortal objects; a tuple held as its bytes field by field, where its
//! layout places each field.

use crate::abi::layout as abi;
use crate::ast::literal::Literal;
use crate::ast::type_arguments::argument_type;
use crate::ast::types::{scalar_bits, scalar_width, TypeKind};
use crate::codegen::cranelift::rc::{declare_callback, ElementCallbacks};
use crate::codegen::cranelift::stable_headers::StableHeaders;
use crate::codegen::cranelift::translator::{
    array_slot_size, FunctionTranslator, ModuleCtx, StaticData, TypeCtx,
};
use crate::codegen::cranelift::value_locals::ValueLocals;
use crate::error::CodegenError;
use crate::mir::symbol::{ConstantTablePart, StringLiteralPart, Symbol};
use crate::mir::type_facts::TypeFacts;
use crate::mir::{ConstantLeaf, ConstantTable};

use cranelift_codegen::ir::types as cl_types;
use cranelift_codegen::ir::{InstBuilder, Value};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{DataDescription, DataId, Linkage, Module};
use cranelift_object::ObjectModule;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The fewest bytes a table's elements are aligned to: a word, the widest a
/// scalar element is read at.
const ELEMENTS_MIN_ALIGN: u32 = 8;

/// The constant tables a module's code reads, each numbered once, in the
/// order it is first met, so a build numbers them the same every time.
///
/// Lowering hands every read of one `const` the one table it decided for
/// that declaration, so a table is known by its address: hashing its content
/// would walk the whole table at every read. Two declarations holding equal
/// elements are two tables. `tables` keeps every table numbered alive, so no
/// address is reused while it names one.
#[derive(Default)]
pub(crate) struct ConstantTables {
    indices: HashMap<*const ConstantTable, usize>,
    tables: Vec<Rc<ConstantTable>>,
}

impl ConstantTables {
    /// The number of `table`, numbering it when it is new.
    pub(crate) fn index_of(&mut self, table: &Rc<ConstantTable>) -> usize {
        let next = self.tables.len();
        let index = *self.indices.entry(Rc::as_ptr(table)).or_insert(next);
        if index == next {
            self.tables.push(Rc::clone(table));
        }
        index
    }
}

/// An element word that holds the address of another immortal object: a
/// string literal's or a nested table's.
enum PlacedAddress {
    String(usize),
    Table(usize),
}

/// The bytes of a table's elements and the words in them a relocation fills.
struct ElementBytes {
    bytes: Vec<u8>,
    addresses: Vec<(u32, PlacedAddress)>,
}

impl<'a> FunctionTranslator<'a> {
    /// The value a read of `table` yields: a reference to its object
    /// ([`reference_offset`]). The object is declared here and defined with
    /// every other table once the module's functions are translated.
    pub(crate) fn translate_constant_table(
        builder: &mut FunctionBuilder,
        ctx: &mut ModuleCtx,
        table: &Rc<ConstantTable>,
        ptr_type: cl_types::Type,
    ) -> Result<Value, CodegenError> {
        let index = ctx.statics.constant_tables.index_of(table);
        let header = declare_static(
            ctx.module,
            Symbol::constant_table(index, ConstantTablePart::Header),
        )?;
        let global = ctx.module.declare_data_in_func(header, builder.func);
        let address = builder.ins().symbol_value(ptr_type, global);
        Ok(builder
            .ins()
            .iadd_imm_s(address, reference_offset(ptr_type)?))
    }
}

/// The offset from a counted object's address to a reference to it, as the
/// ABI lays the object out ([`abi::object_reference_offset`]).
pub(crate) fn reference_offset(ptr_type: cl_types::Type) -> Result<i64, CodegenError> {
    i64::try_from(abi::object_reference_offset(ptr_type.bytes())).map_err(|_| {
        CodegenError::Internal("a counted object's header lies past any address".to_string())
    })
}

/// Defines every constant table `statics` holds, and every table nested in
/// one, numbering each nested table as it is met. A string an element holds
/// is numbered among the module's string literals, so this runs before they
/// are defined.
pub(crate) fn define_constant_tables(
    module: &mut ObjectModule,
    facts: &TypeFacts,
    statics: &mut StaticData,
) -> Result<(), CodegenError> {
    let (values, stable_headers) = (ValueLocals::none(), StableHeaders::none());
    let (no_params, no_out_params) = (HashSet::new(), HashMap::new());
    let type_ctx = TypeCtx {
        local_types: &[],
        facts,
        ptr_type: module.isa().pointer_type(),
        out_param_ptr_vars: &no_out_params,
        open_params: &no_params,
        bound_params: &no_params,
        values: &values,
        stable_headers: &stable_headers,
    };
    // Defining a table numbers the tables nested in it, appending them to
    // the list this walks, so it walks by index until none is left.
    let mut index = 0;
    while let Some(table) = statics.constant_tables.tables.get(index).cloned() {
        define_table(module, statics, &table, index, &type_ctx)?;
        index += 1;
    }
    Ok(())
}

/// Defines the `index`-th table: its header object, relocated to its
/// elements and to each callback its element type carries.
fn define_table(
    module: &mut ObjectModule,
    statics: &mut StaticData,
    table: &ConstantTable,
    index: usize,
    type_ctx: &TypeCtx,
) -> Result<(), CodegenError> {
    let element = table_element_kind(table)?;
    let ptr_size = type_ctx.ptr_type.bytes();
    let slot = usize::try_from(array_slot_size(element, type_ctx))
        .map_err(|_| table_error(table, "has a negative slot width"))?;
    let callbacks = FunctionTranslator::element_callbacks(element, type_ctx)?;
    let count = word(table, table.elements.len())?;
    let header_bytes = abi::array_table_header(
        count,
        word(table, slot)?,
        callbacks.order.kind_word(),
        ptr_size,
    );
    let mut header = DataDescription::new();
    header.set_align(u64::from(ptr_size));
    header.define(header_bytes.into_boxed_slice());
    if count > 0 {
        let elements = define_elements(module, statics, table, index, slot, type_ctx)?;
        let elements = module.declare_data_in_data(elements, &mut header);
        header.write_data_addr(header_word(abi::ARRAY_DATA, ptr_size)?, elements, 0);
    }
    relocate_callbacks(module, &mut header, &callbacks, type_ctx.ptr_type)?;
    define_static(
        module,
        Symbol::constant_table(index, ConstantTablePart::Header),
        &header,
    )
    .map(|_| ())
}

/// Defines the elements of the `index`-th table, `slot` bytes apart.
fn define_elements(
    module: &mut ObjectModule,
    statics: &mut StaticData,
    table: &ConstantTable,
    index: usize,
    slot: usize,
    type_ctx: &TypeCtx,
) -> Result<DataId, CodegenError> {
    let element = table_element_kind(table)?;
    let size = (slot.checked_mul(table.elements.len()))
        .ok_or_else(|| table_error(table, "spans more bytes than an address reaches"))?;
    let mut out = ElementBytes {
        bytes: vec![0; size],
        addresses: Vec::new(),
    };
    for (position, leaf) in table.elements.iter().enumerate() {
        let offset = (position.checked_mul(slot))
            .ok_or_else(|| table_error(table, "places an element past any address"))?;
        write_leaf(&mut out, statics, leaf, element, offset, type_ctx)?;
    }
    let align = (type_ctx.value_layout(element)).map_or(ELEMENTS_MIN_ALIGN, |layout| {
        layout.align.max(ELEMENTS_MIN_ALIGN)
    });
    let mut elements = DataDescription::new();
    elements.set_align(u64::from(align));
    elements.define(out.bytes.into_boxed_slice());
    relocate_addresses(module, &mut elements, out.addresses, type_ctx.ptr_type)?;
    define_static(
        module,
        Symbol::constant_table(index, ConstantTablePart::Elements),
        &elements,
    )
}

/// Points each callback word of a table's `header` at the function
/// `callbacks` plans for it; a word with none stays zero.
fn relocate_callbacks(
    module: &mut ObjectModule,
    header: &mut DataDescription,
    callbacks: &ElementCallbacks,
    ptr_type: cl_types::Type,
) -> Result<(), CodegenError> {
    let call_conv = module.isa().default_call_conv();
    let planned = [
        (abi::ARRAY_DROP, &callbacks.drop),
        (abi::ARRAY_CLONE, &callbacks.clone),
        (abi::ARRAY_ORDER_COMPARE, &callbacks.order.compare),
    ];
    for (word, callback) in planned {
        let Some(callback) = callback else { continue };
        let function = declare_callback(callback, module, ptr_type, call_conv)?;
        let function = module.declare_func_in_data(function, header);
        header.write_function_addr(header_word(word, ptr_type.bytes())?, function);
    }
    Ok(())
}

/// Points each element word in `addresses` at the object it names, as a
/// reference to that object ([`reference_offset`]).
fn relocate_addresses(
    module: &mut ObjectModule,
    elements: &mut DataDescription,
    addresses: Vec<(u32, PlacedAddress)>,
    ptr_type: cl_types::Type,
) -> Result<(), CodegenError> {
    let reference = reference_offset(ptr_type)?;
    for (offset, placed) in addresses {
        let object = match placed {
            PlacedAddress::String(index) => string_literal_object(module, index)?,
            PlacedAddress::Table(index) => declare_static(
                module,
                Symbol::constant_table(index, ConstantTablePart::Header),
            )?,
        };
        let object = module.declare_data_in_data(object, elements);
        elements.write_data_addr(offset, object, reference);
    }
    Ok(())
}

/// Declares the object of the `index`-th string literal, which the module's
/// string literals define, exported as every string literal is.
fn string_literal_object(module: &mut ObjectModule, index: usize) -> Result<DataId, CodegenError> {
    let name = Symbol::string_literal(index, StringLiteralPart::Object).link_name();
    module
        .declare_data(&name, Linkage::Export, false, false)
        .map_err(|e| static_error("declare", &name, &e))
}

/// Writes `leaf`, an element or a tuple member of type `kind`, at `offset`.
fn write_leaf(
    out: &mut ElementBytes,
    statics: &mut StaticData,
    leaf: &ConstantLeaf,
    kind: &TypeKind,
    offset: usize,
    type_ctx: &TypeCtx,
) -> Result<(), CodegenError> {
    match leaf {
        ConstantLeaf::Scalar(literal) => write_scalar(&mut out.bytes, offset, literal, kind)
            .ok_or_else(|| leaf_error(leaf, kind, "is no value a slot of that type holds"))?,
        ConstantLeaf::String(text) if matches!(kind, TypeKind::String) => {
            let index = statics.string_literal_index(text);
            out.addresses
                .push((address_offset(offset)?, PlacedAddress::String(index)));
        }
        ConstantLeaf::Table(table) if kind.sequence_element_kind().is_some() => {
            let index = statics.constant_tables.index_of(table);
            out.addresses
                .push((address_offset(offset)?, PlacedAddress::Table(index)));
        }
        ConstantLeaf::Tuple(members) => {
            write_tuple(out, statics, (leaf, members), kind, offset, type_ctx)?;
        }
        ConstantLeaf::String(_) | ConstantLeaf::Table(_) => {
            return Err(leaf_error(leaf, kind, "is not of that type"));
        }
    }
    Ok(())
}

/// Writes the `members` of a tuple `leaf` of type `kind`, held as its
/// bytes, each where the tuple's layout places it.
fn write_tuple(
    out: &mut ElementBytes,
    statics: &mut StaticData,
    (leaf, members): (&ConstantLeaf, &[ConstantLeaf]),
    kind: &TypeKind,
    offset: usize,
    type_ctx: &TypeCtx,
) -> Result<(), CodegenError> {
    let layout = (type_ctx.value_layout(kind))
        .ok_or_else(|| leaf_error(leaf, kind, "is a tuple not held as its bytes"))?;
    let TypeKind::Tuple(member_types) = kind else {
        return Err(leaf_error(
            leaf,
            kind,
            "is a tuple of a type that is no tuple",
        ));
    };
    if members.len() != member_types.len() || members.len() != layout.fields.len() {
        return Err(leaf_error(
            leaf,
            kind,
            "has a member count its type does not",
        ));
    }
    for ((member, ty), field) in members.iter().zip(member_types).zip(&layout.fields) {
        let ty = argument_type(ty)
            .ok_or_else(|| leaf_error(leaf, kind, "is a tuple with a member that is no type"))?;
        let at = (usize::try_from(field.offset).ok())
            .and_then(|field| offset.checked_add(field))
            .ok_or_else(|| leaf_error(leaf, kind, "places a member past any address"))?;
        write_leaf(out, statics, member, &ty.kind, at, type_ctx)?;
    }
    Ok(())
}

/// Writes the number or boolean `literal` into the slot of type `kind` at
/// `offset` of `bytes`: the bits it holds there ([`scalar_bits`]), at its
/// scalar width, little-endian. `None` when the slot cannot hold the literal
/// exactly, or lies past the end of `bytes`.
fn write_scalar(bytes: &mut [u8], offset: usize, literal: &Literal, kind: &TypeKind) -> Option<()> {
    let width = usize::try_from(scalar_width(kind)?).ok()?;
    let bits = scalar_bits(kind, literal)?.to_le_bytes();
    let slot = bytes.get_mut(offset..offset.checked_add(width)?)?;
    slot.copy_from_slice(bits.get(..width)?);
    Some(())
}

/// The element type of `table`, which declares an array.
fn table_element_kind(table: &ConstantTable) -> Result<&TypeKind, CodegenError> {
    (table.ty.kind.sequence_element_kind())
        .ok_or_else(|| table_error(table, "declares a type that holds no elements"))
}

/// Declares the read-only datum `symbol` names, local to the module: only
/// the module's own code and tables refer to a table.
fn declare_static(module: &mut ObjectModule, symbol: Symbol) -> Result<DataId, CodegenError> {
    let name = symbol.link_name();
    module
        .declare_data(&name, Linkage::Local, false, false)
        .map_err(|e| static_error("declare", &name, &e))
}

/// Declares and defines the read-only datum `symbol` names as `description`.
fn define_static(
    module: &mut ObjectModule,
    symbol: Symbol,
    description: &DataDescription,
) -> Result<DataId, CodegenError> {
    let name = symbol.link_name();
    let id = (module.declare_data(&name, Linkage::Local, false, false))
        .map_err(|e| static_error("declare", &name, &e))?;
    module
        .define_data(id, description)
        .map_err(|e| static_error("define", &name, &e))?;
    Ok(id)
}

/// The failure to `verb` the read-only datum `name`.
fn static_error(verb: &str, name: &str, error: &impl std::fmt::Display) -> CodegenError {
    CodegenError::Module(format!(
        "cannot {verb} the read-only datum `{name}`: {error}"
    ))
}

/// The byte offset of header word `word` in a table's object.
fn header_word(word: usize, ptr_size: u32) -> Result<u32, CodegenError> {
    address_offset(abi::object_word_offset(word, ptr_size))
}

fn address_offset(offset: usize) -> Result<u32, CodegenError> {
    u32::try_from(offset)
        .map_err(|_| CodegenError::Internal(format!("a constant table spans past byte {offset}")))
}

/// `value`, a count or a width of `table`, as a header word.
fn word(table: &ConstantTable, value: usize) -> Result<u64, CodegenError> {
    u64::try_from(value).map_err(|_| table_error(table, "counts past a header word"))
}

fn table_error(table: &ConstantTable, what: &str) -> CodegenError {
    CodegenError::Internal(format!("the constant table of `{}` {what}", table.ty))
}

fn leaf_error(leaf: &ConstantLeaf, kind: &TypeKind, what: &str) -> CodegenError {
    CodegenError::Internal(format!(
        "the constant table element {}, laid out as `{kind}`, {what}",
        leaf_tag(leaf)
    ))
}

/// A short name for `leaf` in a message: a scalar as written, anything
/// holding more by what it is and how many it holds, never all of it.
fn leaf_tag(leaf: &ConstantLeaf) -> String {
    match leaf {
        ConstantLeaf::Scalar(literal) => format!("`{literal}`"),
        ConstantLeaf::String(text) => format!("a string of {} bytes", text.len()),
        ConstantLeaf::Table(table) => format!("a table of {}", table.elements.len()),
        ConstantLeaf::Tuple(members) => format!("a tuple of {}", members.len()),
    }
}
