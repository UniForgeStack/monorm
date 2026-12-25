//! The type model of a validator: the text of one file in, the resolved types or the first error out.

mod resolve;

pub use resolve::parse;
pub use schema_syntax::{Error, Pos, Result};

/// The name of the tool in error texts.
pub const TOOL: &str = "vali";

/// The types of one file, in source order.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    types: Vec<TypeDecl>,
}

/// The key of a type in its `Schema`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(usize);

impl Schema {
    pub fn types(&self) -> &[TypeDecl] {
        &self.types
    }

    pub fn get(&self, id: TypeId) -> &TypeDecl {
        &self.types[id.0]
    }

    pub fn find(&self, name: &str) -> Option<&TypeDecl> {
        self.types.iter().find(|t| t.name == name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeDecl {
    pub pos: Pos,
    pub name: String,
    pub kind: TypeKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeKind {
    Object(Vec<Field>),
    /// The values in source order.
    Enum(Vec<String>),
    /// `type Pet = Cat | Dog`: each member is an object type.
    Union {
        members: Vec<TypeId>,
        /// The field whose literal selects the member. Only a union with one member can have none.
        discriminator: Option<String>,
    },
    /// `type Status = "active" | "blocked"`.
    Literals(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub pos: Pos,
    pub name: String,
    pub ty: FieldType,
    pub list: bool,
    pub optional: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldType {
    Scalar(Scalar),
    Literal(String),
    Type(TypeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    BigInt,
    Int,
    Float,
    Boolean,
    String,
    DateTime,
    Duration,
    Json,
    Decimal,
    Bytes,
}

impl Scalar {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "BigInt" => Scalar::BigInt,
            "Int" => Scalar::Int,
            "Float" => Scalar::Float,
            "Boolean" => Scalar::Boolean,
            "String" => Scalar::String,
            "DateTime" => Scalar::DateTime,
            "Duration" => Scalar::Duration,
            "Json" => Scalar::Json,
            "Decimal" => Scalar::Decimal,
            "Bytes" => Scalar::Bytes,
            _ => return None,
        })
    }
}
