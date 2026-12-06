//! A relation's definition as the statements that would create it, rebuilt
//! from the catalog in the engine's language.

mod cassandra;
mod postgres;

use crate::engine::Engine;
use crate::model::{Schema, Table};

/// Lines, so the Structure panel can draw and yank them one at a time.
#[must_use]
pub fn statements(engine: Engine, schema: &Schema, table: &Table) -> Vec<String> {
    match engine {
        Engine::Postgres => postgres::statements(schema, table),
        Engine::Cassandra => cassandra::statements(schema, table),
    }
}

/// A schema or keyspace and everything in it, in an order the engine
/// accepts as one script.
#[must_use]
pub fn schema_statements(engine: Engine, schema: &Schema) -> Vec<String> {
    match engine {
        Engine::Postgres => postgres::schema_statements(schema),
        Engine::Cassandra => cassandra::schema_statements(schema),
    }
}

/// A blank line between blocks.
fn joined(blocks: Vec<Vec<String>>) -> Vec<String> {
    let mut lines = Vec::new();
    for block in blocks {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(block);
    }
    lines
}

/// Bare when the engine would read it back unchanged, quoted otherwise.
#[must_use]
pub fn ident(engine: Engine, name: &str) -> String {
    match engine {
        Engine::Postgres => postgres::ident(name),
        Engine::Cassandra => cassandra::ident(name),
    }
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}
