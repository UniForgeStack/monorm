//! JSON, one format of a value. A format reads bytes to a [`Tree`](crate::Tree), and writes a value of a type as bytes.

mod read;

pub use read::read;
