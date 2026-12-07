//! Dropping a namespace or table, or deleting rows.

use crate::connection::Transaction;
use crate::contents::{ContentsState, Subject, TableRef};
use crate::drop::{DropPrompt, Target};
use crate::engine::Engine;
use crate::jobs::Dropping;
use crate::key;
use crate::log::Outcome;
use crate::model::{Applied, Catalog, DbError, Key, QueryId, Row, Table};
use crate::overlay::{Message, Overlay};
use crate::panel::Panel;
use crate::sql::NotTableRows;
use crate::state::State;
use crate::style::Severity;
use crate::tree::Node;

use super::{
    Decision, Effect, edit_line, logged, raise, refuse_read_only, spanned, statement_subject,
    submit, submit_into_contents,
};

/// Shared by `d` and the hint bar, so the bar cannot promise what the key
/// refuses. Session-level refusals are [`open_drop`]'s.
pub(crate) fn drop_target(state: &State) -> Option<Target> {
    match state.focus() {
        Panel::Objects => tree_target(state),
        Panel::Contents => rows_target(state).ok(),
        Panel::Structure | Panel::Queries => None,
    }
}

/// Not the range: "drop these four" is a different question.
pub(super) fn tree_target(state: &State) -> Option<Target> {
    if state.tables.selects_many() {
        return None;
    }

    match state.tables.selected(state.schema()?)? {
        // Not offered: dropping a database is not a tree gesture.
        Node::Database { .. } => None,
        Node::Schema { namespace, .. } => Some(Target::Schema {
            name: namespace.name.clone(),
            kind: namespace.kind(),
        }),
        Node::Table { namespace, table } => {
            Some(Target::Table(TableRef::in_schema(namespace, &table.name)))
        }
    }
}

/// The whole range, by primary key, in every selection mode: a column range
/// addresses no row. `Err` says why, for the toast.
pub(super) fn rows_target(state: &State) -> Result<Target, String> {
    const UNADDRESSED: &str = "these rows cannot be addressed by primary key";

    let ContentsState::Loaded { subject, page, .. } = state.contents.state() else {
        return Err(UNADDRESSED.to_owned());
    };
    let catalog = state
        .schema()
        .ok_or_else(|| "the schema has not loaded".to_owned())?;
    let (table, described) = match subject {
        Subject::Table(table) => {
            let described = catalog
                .schemas
                .get(&table.namespace)
                .and_then(|namespace| namespace.tables.get(&table.table))
                .ok_or_else(|| format!("the schema no longer has {}", table.qualified()))?;
            (table.clone(), described)
        }
        Subject::Typed(sql) => typed_table(state.engine(), catalog, sql, &page.page().columns)?,
        Subject::Plan(..) => return Err("a plan's rows are not a table's".to_owned()),
    };

    let selected = spanned(&state.contents.rows, state.contents.cursor.index());
    // `GridPage::row`: the cursor counts drawn rows, so indexing `page.rows`
    // deletes the wrong row in a sorted or filtered grid.
    let rows: Vec<&Row> = selected
        .indices()
        .map(|index| page.row(index))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| UNADDRESSED.to_owned())?;

    if key::columns(described).is_empty() {
        return Err(format!("{} has no primary key", table.qualified()));
    }

    Target::rows(
        state.engine(),
        &table,
        described,
        &page.page().columns,
        rows.into_iter(),
    )
    .ok_or_else(|| UNADDRESSED.to_owned())
}

/// A typed read's rows are its table's when it is one ungrouped `SELECT` that
/// passes every key column through under its own name. An unqualified name is
/// taken only where one namespace holds it: the tree cursor is not what the
/// server resolved it against.
fn typed_table<'a>(
    engine: Engine,
    catalog: &'a Catalog,
    sql: &str,
    columns: &[String],
) -> Result<(TableRef, &'a Table), String> {
    let read = crate::sql::table_read(engine, sql).map_err(|why| {
        match why {
            NotTableRows::NotOneTable => "only a single-table SELECT can delete its rows",
            NotTableRows::Grouped => "grouped rows are not a table's rows",
            NotTableRows::Json => "SELECT JSON rows carry no key columns",
        }
        .to_owned()
    })?;
    let name = &read.table;

    let mut holders = catalog.schemas.values().filter(|namespace| {
        name.namespace
            .as_ref()
            .is_none_or(|wanted| *wanted == namespace.name)
            && namespace.tables.contains_key(&name.table)
    });
    let namespace = match (holders.next(), holders.next()) {
        (Some(namespace), None) => namespace,
        (None, _) => return Err(format!("the schema has no table {}", name.table)),
        (Some(_), Some(_)) => {
            return Err(format!(
                "qualify {}: more than one {} holds it",
                name.table,
                engine.namespace()
            ));
        }
    };
    let described = &namespace.tables[&name.table];

    // A heading the page holds twice is the first's, whichever that is.
    if let Some(missing) = key::columns(described).into_iter().find(|(column, _)| {
        !read.passes_through(column) || columns.iter().filter(|c| c == column).count() != 1
    }) {
        return Err(format!(
            "select {} as itself to delete these rows",
            missing.0
        ));
    }

    Ok((TableRef::in_schema(namespace, &name.table), described))
}

/// Silent refusals are greyed on the bar. The posture refusal is not silent:
/// the user is owed which connection forbids it.
pub(super) fn open_drop(state: &mut State) {
    if !state.posture().permits_mutation() {
        refuse_read_only(state, "drop and delete");
        return;
    }

    if state.dropping.is_some() {
        state.notify(Severity::Info, "a drop is already running");
        return;
    }
    if !state.geometry.drop_fits() {
        state.notify(Severity::Info, "no room to draw the confirmation");
        return;
    }

    let target = match state.focus() {
        Panel::Contents => rows_target(state),
        Panel::Objects if state.tables.selects_many() => {
            Err("drop takes one node, not a selection".to_owned())
        }
        Panel::Objects | Panel::Structure | Panel::Queries => {
            drop_target(state).ok_or_else(String::new)
        }
    };
    let target = match target {
        Ok(target) => target,
        Err(why) => {
            if !why.is_empty() {
                state.notify(Severity::Info, why);
            }
            return;
        }
    };

    state.overlay = Some(Overlay::Drop(DropPrompt::opened(
        state.engine(),
        target,
        state.posture(),
    )));
    state.dirty = true;
}

/// `⏎` runs the typed spelling only once the name matches.
pub(super) fn drop_key(state: &mut State, key: Key) -> Vec<Effect> {
    let decision = {
        let Some(Overlay::Drop(prompt)) = &mut state.overlay else {
            return Vec::new();
        };

        if prompt.takes_text() {
            typed_key(prompt, key)
        } else {
            yes_no_key(key)
        }
    };

    state.dirty = true;

    match decision {
        Decision::Nothing => Vec::new(),
        Decision::Close => {
            state.overlay = None;
            Vec::new()
        }
        Decision::Run => start_drop(state),
    }
}

pub(super) const fn yes_no_key(key: Key) -> Decision {
    match key {
        Key::Char('y') => Decision::Run,
        Key::Char('n') | Key::Escape => Decision::Close,
        _ => Decision::Nothing,
    }
}

/// Every printable key is text, `n` included: `nation` must be typeable.
pub(super) fn typed_key(prompt: &mut DropPrompt, key: Key) -> Decision {
    match key {
        Key::Escape => Decision::Close,
        Key::Enter if prompt.confirmed() => Decision::Run,
        Key::Enter => Decision::Nothing,
        _ => {
            if let Some(line) = prompt.typed_mut() {
                edit_line(line, key);
            }
            Decision::Nothing
        }
    }
}

/// `submit` re-checks the posture, so one that changed under an open
/// confirmation is still refused.
pub(super) fn start_drop(state: &mut State) -> Vec<Effect> {
    let Some(Overlay::Drop(prompt)) = state.overlay.take() else {
        return Vec::new();
    };

    let target = prompt.target().clone();
    let stmt = if state.transaction == Transaction::Idle {
        prompt.statement()
    } else {
        prompt.statement().joining()
    };
    let log_subject = statement_subject(&stmt);

    match submit(state, stmt) {
        Ok((query, effects)) => {
            state.dropping = Some(Dropping::started(query, target));
            effects
        }
        Err(error) => {
            // Logged too: the modal is gone once dismissed.
            logged(
                state,
                log_subject,
                Outcome::Rejected {
                    reason: error.to_string(),
                },
            );
            raise(
                state,
                Message {
                    title: "Not dropped".to_owned(),
                    message: error.to_string(),
                    severity: Severity::Danger,
                },
            );
            Vec::new()
        }
    }
}

/// Dropped unless `query` is the outstanding drop: both result arms call this.
/// Success reloads the schema, since the tree names a node that is gone.
pub(super) fn finish_drop(
    state: &mut State,
    query: QueryId,
    result: Result<Option<Applied>, &DbError>,
) -> Vec<Effect> {
    if state.dropping.as_ref().map(Dropping::query) != Some(query) {
        return Vec::new();
    }
    let Some(dropped) = state.dropping.take() else {
        return Vec::new();
    };
    state.dirty = true;

    let applied = match result {
        Ok(applied) => applied,
        Err(error) => {
            raise(
                state,
                Message {
                    title: "Not dropped".to_owned(),
                    message: error.to_string(),
                    severity: Severity::Danger,
                },
            );
            return Vec::new();
        }
    };

    state.notify(
        Severity::Info,
        match (dropped.target(), applied) {
            // Rows another session removed since the grid loaded count none.
            (Target::Rows { table, .. }, Some(Applied::Counted(count))) => format!(
                "deleted {count} {} from {}",
                crate::drop::rows(count),
                table.qualified()
            ),
            (Target::Rows { .. }, _) => format!("deleted {}", dropped.target().qualified()),
            (Target::Schema { .. } | Target::Table(_), _) => {
                format!("dropped {}", dropped.target().qualified())
            }
        },
    );

    match dropped.target() {
        Target::Rows { table, .. } => {
            let table = table.clone();
            let stmt = state.browse(&table);

            submit_into_contents(state, Subject::Table(table), stmt)
        }
        Target::Schema { .. } | Target::Table(_) => {
            let Some(conn) = state.conn_id() else {
                return Vec::new();
            };

            super::connections::read_schema(state, conn)
        }
    }
}
