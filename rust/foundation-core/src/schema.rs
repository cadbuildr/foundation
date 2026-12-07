//! Schema tables. The data lives in the generated `crate::gen` (from `fdn rust`);
//! this module defines its shape and the lookups the runtime needs.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::gen;
use crate::node::NodeRef;
use crate::rt::{Ctx, R};
use crate::value::Value;

pub type TypeId = u16;
pub type FieldIdx = u8;
pub type EnumId = u16;
pub type UnionId = u16;
pub type ExternId = u16;

/// The base type of a field: a scalar, a node type, a union of node types or an enum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Float,
    Int,
    Str,
    Bool,
    /// An opaque host value (`scalar Any`).
    Any,
    Node(TypeId),
    Union(UnionId),
    Enum(EnumId),
}

/// A field type. `optional` is the optionality of the generated Python field
/// (`T?`, derived and expansion fields are optional there).
#[derive(Clone, Copy, Debug)]
pub struct FieldType {
    pub base: Base,
    pub list: bool,
    pub optional: bool,
    pub elem_optional: bool,
}

pub type DeriveFn = fn(&Ctx, &NodeRef) -> R<Value>;
pub type DefaultFn = fn(&Ctx) -> R<Value>;
pub type ExpandFn = fn(&Ctx, &NodeRef) -> R<Value>;
pub type MethodFn = fn(&Ctx, Option<&NodeRef>, &[Value]) -> R<Value>;
pub type CastFn = fn(&Ctx, &Value) -> R<Value>;

pub enum FieldValue {
    /// Given by the caller.
    Plain,
    /// `x: T = <expr>`. `eager`: evaluated at construction (required field);
    /// otherwise when the DAG converter (or a dotted path) first reads it.
    Default { eval: DefaultFn, eager: bool },
    /// `x: T = derive <expr>`.
    Derive { eval: DeriveFn, in_dag: bool },
    /// `x: T = derive extern f`.
    DeriveExtern { ext: ExternId, in_dag: bool },
    /// `expand x: Target { … }`.
    Expand { target: TypeId, build: ExpandFn },
}

impl FieldValue {
    /// Fields computed lazily on read (Python `@compute`).
    pub fn is_derived(&self) -> bool {
        matches!(self, FieldValue::Derive { .. } | FieldValue::DeriveExtern { .. })
    }
}

pub struct FieldInfo {
    pub name: &'static str,
    pub ty: FieldType,
    pub value: FieldValue,
}

pub struct ParamInfo {
    pub name: &'static str,
    pub ty: FieldType,
    pub default: Option<fn() -> Value>,
}

pub enum MethodBody {
    Extern(ExternId),
    Expr(MethodFn),
}

pub struct MethodInfo {
    pub name: &'static str,
    pub is_static: bool,
    pub params: &'static [ParamInfo],
    pub returns: FieldType,
    pub body: MethodBody,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Float,
    Int,
    Str,
    Bool,
}

pub enum CastKind {
    /// Convert the scalar to the cast field's type (`float(v)`, `int(v)`, …).
    Generic,
    Extern(ExternId),
    Expr(CastFn),
}

pub struct CastInfo {
    pub field: FieldIdx,
    pub scalars: &'static [Scalar],
    pub kind: CastKind,
}

pub struct TypeInfo {
    pub name: &'static str,
    pub fields: &'static [FieldInfo],
    pub positional: &'static [FieldIdx],
    pub cast: Option<CastInfo>,
    /// The field holding the expansion, for expandable types.
    pub expand: Option<FieldIdx>,
    /// Has derived or default fields (Python `Computable`: `obj.compute(f)` exists).
    pub computable: bool,
    /// Registers itself in its sketch on construction (Python `SketchElementMixin`).
    pub sketch_element: bool,
    /// Casts scalars assigned to `*Parameter` fields (Python `ParameterFieldsMixin`).
    pub parameter_fields: bool,
    pub methods: &'static [MethodInfo],
}

impl TypeInfo {
    pub fn field_index(&self, name: &str) -> Option<FieldIdx> {
        self.fields.iter().position(|f| f.name == name).map(|i| i as FieldIdx)
    }
    pub fn field(&self, f: FieldIdx) -> &'static FieldInfo {
        &self.fields[f as usize]
    }
    pub fn method(&self, name: &str) -> Option<&'static MethodInfo> {
        self.methods.iter().find(|m| m.name == name)
    }
}

pub struct EnumInfo {
    pub name: &'static str,
    pub values: &'static [&'static str],
}

pub struct UnionInfo {
    pub name: &'static str,
    pub members: &'static [TypeId],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternKind {
    Derive,
    Method,
    Cast,
}

pub struct ExternInfo {
    pub name: &'static str,
    pub kind: ExternKind,
    /// `Node.member` that name it.
    pub uses: &'static [&'static str],
}

pub fn type_info(t: TypeId) -> &'static TypeInfo {
    &gen::TYPES[t as usize]
}

pub fn enum_info(e: EnumId) -> &'static EnumInfo {
    &gen::ENUMS[e as usize]
}

pub fn union_info(u: UnionId) -> &'static UnionInfo {
    &gen::UNIONS[u as usize]
}

pub fn extern_info(x: ExternId) -> &'static ExternInfo {
    &gen::EXTERNS[x as usize]
}

struct Names {
    types: HashMap<&'static str, TypeId>,
    enums: HashMap<&'static str, EnumId>,
    externs: HashMap<&'static str, ExternId>,
}

fn names() -> &'static Names {
    static N: OnceLock<Names> = OnceLock::new();
    N.get_or_init(|| Names {
        types: gen::TYPES.iter().enumerate().map(|(i, t)| (t.name, i as TypeId)).collect(),
        enums: gen::ENUMS.iter().enumerate().map(|(i, e)| (e.name, i as EnumId)).collect(),
        externs: gen::EXTERNS.iter().enumerate().map(|(i, e)| (e.name, i as ExternId)).collect(),
    })
}

pub fn type_by_name(name: &str) -> Option<TypeId> {
    names().types.get(name).copied()
}

pub fn enum_by_name(name: &str) -> Option<EnumId> {
    names().enums.get(name).copied()
}

pub fn extern_by_name(name: &str) -> Option<ExternId> {
    names().externs.get(name).copied()
}

pub fn type_count() -> usize {
    gen::TYPES.len()
}

/// Does a value of node type `t` fit a field of base type `b`?
pub fn node_fits(b: Base, t: TypeId) -> bool {
    match b {
        Base::Node(x) => x == t,
        Base::Union(u) => union_info(u).members.contains(&t),
        Base::Any => true,
        _ => false,
    }
}
