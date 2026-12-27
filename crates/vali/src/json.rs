//! JSON, one format of a value. A format reads bytes to a [`Tree`](crate::Tree), and writes a value of a type as bytes.

mod read;
mod schema;
mod write;

pub use read::read;
pub use schema::{schema, Direction, Gap, JsonSchema, SchemaOptions, Target};
pub use write::{write, write_tree};
