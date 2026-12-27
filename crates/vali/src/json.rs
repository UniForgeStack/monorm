//! JSON, one format of a value. A format reads bytes to a [`Tree`](crate::Tree), and writes a value of a type as bytes.

mod read;
mod schema;
mod write;

pub use read::{read, text_at, tree_at};
pub use schema::{schema, Direction, Gap, JsonSchema, SchemaOptions, Target};
pub use write::{put_float, put_int, put_scalar, put_text, write, write_tree};
