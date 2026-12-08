//! The whole application state: one root struct over per-panel modules
//! (architecture.md §11).

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::buffers::Buffers;
use crate::clock::Stamp;
use crate::config::{Config, ConnectionConfig, ConnectionName};
use crate::connection::{Connection, ConnectionState, SchemaState};
use crate::contents::ContentsPanel;
use crate::ddl::DdlPanel;
use crate::engine::Engine;
use crate::feedback::{Flash, Loader, Toast};
use crate::geometry::Geometry;
use crate::history::Histories;
use crate::jobs::{Committing, Dropping, ExportJob};
use crate::log::{Log, Outcome, Trace};
use crate::model::{Catalog, ConnId, QueryId, Statement};
use crate::overlay::Overlay;
use crate::panel::Panel;
use crate::posture::Posture;
use crate::queries::{QueriesPanel, QueriesTab};
use crate::saved::Saved;
use crate::search::{Search, Searched};
use crate::slide::{Slide, Toward};
use crate::style::Severity;
use crate::theme::ThemeChoice;
use crate::tree::{Node, TablesPanel};

#[derive(Debug, Clone, Default)]
pub struct State {
    pub connection: ConnectionState,
    focus: Panel,
    pub tables: TablesPanel,
    pub contents: ContentsPanel,
    pub ddl: DdlPanel,
    pub queries: QueriesPanel,
    pub log: Log,
    pub histories: Histories,
    pub saved: Saved,
    pub buffers: Buffers,
    /// So a motion knows how far a page is.
    pub geometry: Geometry,
    pub overlay: Option<Overlay>,
    /// A result whose id is absent was cancelled, and is dropped.
    pub in_flight: BTreeMap<QueryId, Statement>,
    pub loader: Loader,
    /// Queries on its way to or from its focused height.
    pub slide: Option<crate::slide::Slide>,
    pub flash: Option<Flash>,
    pub held: Option<crate::pointer::Held>,
    pub toast: Option<Toast>,
    /// Avoids repainting on every repeat of a held key.
    pub dirty: bool,
    pub should_quit: bool,
    /// A name; `ld-inbound` owns what it looks like.
    pub theme: ThemeChoice,
    /// Refreshing it never marks dirty.
    pub now: Stamp,
    /// Mostly unconsumed yet; held so follow-ups have somewhere to read from.
    pub config: Config,
    /// Passed in by `ld-app`: the domain reads no environment.
    pub cwd: PathBuf,
    /// Passed in by `ld-app`. `None` without `$XDG_CONFIG_HOME` or `$HOME`.
    pub config_home: Option<PathBuf>,
    /// One at a time.
    pub export: Option<ExportJob>,
    /// One at a time: a second would race the schema reload the first owes.
    pub dropping: Option<Dropping>,
    /// One at a time: a second would race the first's write-back.
    pub committing: Option<Committing>,
    /// Reset on every connect: a new session starts outside one.
    pub transaction: crate::connection::Transaction,
}

impl State {
    #[must_use]
    pub const fn focus(&self) -> Panel {
        self.focus
    }

    /// Private focus makes this the only way to change it: two panels holding
    /// selections would make `y` ambiguous.
    pub fn focus_on(&mut self, panel: Panel) {
        if self.focus == panel {
            return;
        }

        match self.focus {
            Panel::Objects => self.tables.selection.clear(),
            Panel::Structure => self.ddl.selection.clear(),
            Panel::Contents => {
                self.contents.rows.clear();
                self.contents.columns.clear();
                self.contents.zoom = crate::contents::Zoom::Panels;
            }
            // The panel's unfocused height follows its buffer, so Logs must not
            // stay drawn unfocused.
            Panel::Queries => {
                self.show_queries_tab(QueriesTab::Sql);
                self.queries.stop_editing();
            }
        }

        if self.focus == Panel::Queries || panel == Panel::Queries {
            let toward = if panel == Panel::Queries {
                Toward::Expanded
            } else {
                Toward::Resting
            };
            self.slide = Slide::start(self.config.transition, toward, self.slide);
        }

        self.focus = panel;
    }

    /// The one chokepoint for leaving Logs: a search left applied would keep
    /// `n`/`esc clear` on the bar over a buffer that takes text, and a
    /// selection would name a trail that has moved on.
    pub(crate) fn show_queries_tab(&mut self, tab: QueriesTab) {
        if self.queries.tab() == QueriesTab::Logs && tab != QueriesTab::Logs {
            self.log.set_search(None);
            self.log.selection.clear();
        }

        self.queries.show(tab);
    }

    /// Queries takes text only while its SQL buffer is open.
    #[must_use]
    pub fn takes_text(&self) -> bool {
        self.focus() == Panel::Queries && self.queries.is_editing()
    }

    /// The engine of the connection chosen or open; Postgres before one is.
    #[must_use]
    pub fn engine(&self) -> Engine {
        let name = match &self.connection {
            ConnectionState::Connected(connection) => &connection.name,
            ConnectionState::Connecting { name, .. } => name,
            ConnectionState::Unchosen
            | ConnectionState::Disconnected
            | ConnectionState::Failed(_) => return Engine::default(),
        };
        self.config
            .connections
            .iter()
            .find(|entry| entry.name == *name)
            .map_or_else(Engine::default, ConnectionConfig::engine)
    }

    /// Whether `ld-app` should send [`crate::update::Msg::Frame`]s. The graph
    /// stops under a modal: nothing on it can be watched there.
    #[must_use]
    pub fn animating(&self) -> bool {
        self.slide.is_some()
            || self.contents.column_scroll.gliding()
            || (self.config.motion == crate::config::Motion::On
                && self.contents.shows_graph()
                && self.overlay.is_none())
    }

    /// The safe default without a connection.
    #[must_use]
    pub const fn posture(&self) -> Posture {
        match &self.connection {
            ConnectionState::Connected(connection) => connection.posture,
            ConnectionState::Unchosen
            | ConnectionState::Disconnected
            | ConnectionState::Connecting { .. }
            | ConnectionState::Failed(_) => Posture::ReadOnly,
        }
    }

    #[must_use]
    pub fn history(&self) -> &[crate::history::Entry] {
        self.connected_name()
            .map_or(&[], |name| self.histories.of(name))
    }

    /// After [`init`](crate::init), which may have chosen the default
    /// connection already: the editor shows its buffer.
    pub fn restore_buffers(&mut self, mut buffers: Buffers) {
        if let Some(owner) = self.buffers.owner().cloned() {
            self.queries.replace(buffers.of(&owner));
            buffers.own(owner);
        }
        self.buffers = buffers;
    }

    /// What the history and the saved queries are keyed by.
    #[must_use]
    pub const fn connected_name(&self) -> Option<&ConnectionName> {
        match &self.connection {
            ConnectionState::Connected(connection) => Some(&connection.name),
            ConnectionState::Unchosen
            | ConnectionState::Disconnected
            | ConnectionState::Connecting { .. }
            | ConnectionState::Failed(_) => None,
        }
    }

    #[must_use]
    pub const fn conn_id(&self) -> Option<ConnId> {
        match &self.connection {
            ConnectionState::Connected(connection) => Some(connection.id),
            ConnectionState::Unchosen
            | ConnectionState::Disconnected
            | ConnectionState::Connecting { .. }
            | ConnectionState::Failed(_) => None,
        }
    }

    #[must_use]
    pub const fn schema(&self) -> Option<&Catalog> {
        match &self.connection {
            ConnectionState::Connected(Connection {
                schema: SchemaState::Loaded(schema),
                ..
            }) => Some(schema),
            _ => None,
        }
    }

    /// Every read of a whole table: ordered by its key when the catalog knows
    /// one.
    #[must_use]
    pub fn browse(&self, table: &crate::contents::TableRef) -> Statement {
        let key = self
            .schema()
            .and_then(|catalog| catalog.schemas.get(&table.namespace))
            .and_then(|schema| schema.tables.get(&table.table))
            .and_then(|found| found.primary_key.as_ref())
            .map(|key| key.names().map(str::to_owned).collect::<Vec<_>>())
            .unwrap_or_default();

        Statement::select_all(self.engine(), &table.namespace, &table.table, &key)
    }

    /// What reads `subject` again.
    #[must_use]
    pub fn restate(&self, subject: &crate::contents::Subject) -> Statement {
        use crate::contents::Subject;

        match subject {
            Subject::Table(table) => self.browse(table),
            Subject::Typed(sql) => Statement::typed(self.engine(), sql),
            // Connecting anywhere empties the grid, so the engine still plans.
            Subject::Plan(sql, analysis) => crate::plan::explaining(self.engine(), sql, *analysis)
                .unwrap_or_else(|| Statement::typed(self.engine(), sql)),
        }
    }

    /// The one answer to "which namespace is on screen", shared by completion
    /// and the grid.
    #[must_use]
    pub fn visible_namespace(&self) -> Option<String> {
        let schema = self.schema()?;

        self.tables.selected(schema).and_then(|node| match node {
            Node::Database { .. } => None,
            Node::Schema { namespace, .. } | Node::Table { namespace, .. } => {
                Some(namespace.name.clone())
            }
        })
    }

    /// One method: the borrow checker cannot split `&mut self` across two
    /// accessors.
    pub fn tables_and_schema(&mut self) -> Option<(&mut TablesPanel, &Catalog)> {
        match &self.connection {
            ConnectionState::Connected(Connection {
                schema: SchemaState::Loaded(schema),
                ..
            }) => Some((&mut self.tables, schema)),
            _ => None,
        }
    }

    /// Does nothing before the schema has loaded.
    pub fn move_tree_cursor(&mut self, row: usize) {
        if let Some((tables, schema)) = self.tables_and_schema() {
            tables.go_to(row, schema);
        }
    }

    pub const fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn notify(&mut self, severity: Severity, message: impl Into<String>) {
        self.toast = Some(Toast::new(severity, message));
        self.dirty = true;
    }

    /// What the loader animates for, and the only thing that makes a tick worth
    /// a repaint.
    #[must_use]
    pub fn is_working(&self) -> bool {
        Panel::ALL.iter().any(|&panel| self.is_working_in(panel))
    }

    /// The wait belongs to the panel its result fills: Queries' statements land
    /// in Contents. Queries itself waits on its trail, so the Logs tab animates
    /// every pending entry except connecting and the catalog read, which fill
    /// Objects. On the SQL tab the trail is out of sight, and a second loader
    /// beside Contents' only doubled it.
    #[must_use]
    pub fn is_working_in(&self, panel: Panel) -> bool {
        match panel {
            Panel::Objects => match &self.connection {
                ConnectionState::Connecting { .. } => true,
                ConnectionState::Connected(connection) => {
                    matches!(connection.schema, SchemaState::Loading)
                }
                ConnectionState::Unchosen
                | ConnectionState::Disconnected
                | ConnectionState::Failed(_) => false,
            },
            Panel::Contents => !self.in_flight.is_empty(),
            Panel::Queries => {
                self.queries.tab() == QueriesTab::Logs
                    && self.log.entries().any(|entry| {
                        matches!(
                            entry.outcome(),
                            Outcome::Pending {
                                trace: Trace::Query(_) | Trace::Export(_)
                            }
                        )
                    })
            }
            Panel::Structure => false,
        }
    }

    #[must_use]
    pub fn search(&self, target: Searched) -> Option<&Search> {
        match target {
            Searched::Tables => self.tables.search(),
            Searched::Ddl => self.ddl.search(),
            Searched::Contents => self.contents.search(),
            Searched::Queries => self.log.search(),
        }
    }

    /// Repairs what a search invalidates. Only Tables needs a clamp: forcing
    /// schemas open changes its row count.
    pub fn apply_search(&mut self, target: Searched, search: Option<Search>) {
        match target {
            Searched::Tables => {
                self.tables.set_search(search);
                if let Some((tables, schema)) = self.tables_and_schema() {
                    tables.clamp(schema);
                }
                self.tables.selection.clear();
            }
            // A search drops no DDL row. The line offset waits on
            // `Msg::Measured`, and `clamp_lists` covers the cursor.
            Searched::Ddl => {
                self.ddl.set_search(search);
                self.ddl.selection.clear();
            }
            // Only flags cells, so ranges still address what they did.
            Searched::Contents => self.contents.set_search(search),
            // Flags, never drops, so no clamp; but a fresh search ends a
            // selection being built.
            Searched::Queries => {
                self.log.set_search(search);
                self.log.selection.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DbError;

    fn connected(schema: SchemaState) -> State {
        State {
            connection: ConnectionState::Connected(Connection {
                id: ConnId::next(),
                name: crate::config::ConnectionName::try_new("local").expect("a valid name"),
                posture: Posture::Writable,
                schema,
            }),
            ..State::default()
        }
    }

    #[test]
    fn a_state_that_is_not_connected_is_read_only() {
        for connection in [
            ConnectionState::Disconnected,
            ConnectionState::Connecting {
                conn: ConnId::next(),
                name: crate::config::ConnectionName::try_new("local").expect("a valid name"),
            },
            ConnectionState::Failed(DbError::Timeout),
        ] {
            let state = State {
                connection,
                ..State::default()
            };

            assert_eq!(
                state.posture(),
                Posture::ReadOnly,
                "only a live connection may carry a writable posture"
            );
        }
    }

    #[test]
    fn a_connected_state_carries_its_own_posture() {
        assert_eq!(connected(SchemaState::Loading).posture(), Posture::Writable);
    }

    #[test]
    fn a_schema_is_only_visible_once_it_has_loaded() {
        assert!(connected(SchemaState::Loading).schema().is_none());
        assert!(
            connected(SchemaState::Failed(DbError::Timeout))
                .schema()
                .is_none()
        );
        assert!(
            connected(SchemaState::Loaded(Catalog::default()))
                .schema()
                .is_some()
        );
        assert!(State::default().schema().is_none());
    }

    #[test]
    fn only_the_outstanding_connection_is_current() {
        let conn = ConnId::next();
        let other = ConnId::next();

        assert!(
            ConnectionState::Connecting {
                conn,
                name: crate::config::ConnectionName::try_new("local").expect("a valid name")
            }
            .is_current(conn)
        );
        assert!(
            !ConnectionState::Connecting {
                conn,
                name: crate::config::ConnectionName::try_new("local").expect("a valid name")
            }
            .is_current(other)
        );
        assert!(!ConnectionState::Disconnected.is_current(conn));
        assert!(!ConnectionState::Failed(DbError::Timeout).is_current(conn));
    }

    #[test]
    fn a_search_is_read_back_from_the_panel_it_was_applied_to() {
        let mut state = State::default();

        state.apply_search(Searched::Ddl, Search::literal("ttl"));

        assert_eq!(state.search(Searched::Ddl).map(Search::as_str), Some("ttl"));
        assert_eq!(state.search(Searched::Tables), None);
        assert_eq!(state.search(Searched::Contents), None);
    }

    #[test]
    fn the_three_searches_are_independent() {
        let mut state = State::default();

        state.apply_search(Searched::Tables, Search::fuzzy("ord"));
        state.apply_search(Searched::Contents, Search::literal("null"));

        assert_eq!(
            state.search(Searched::Tables).map(Search::as_str),
            Some("ord")
        );
        assert_eq!(
            state.search(Searched::Contents).map(Search::as_str),
            Some("null")
        );
    }

    #[test]
    fn applying_none_clears_the_one_that_was_there() {
        let mut state = State::default();
        state.apply_search(Searched::Tables, Search::fuzzy("ord"));

        state.apply_search(Searched::Tables, None);

        assert_eq!(state.search(Searched::Tables), None);
    }

    #[test]
    fn the_trails_search_is_read_back_from_the_panel_it_was_applied_to() {
        let mut state = State::default();

        state.apply_search(Searched::Queries, Search::literal("delete"));

        assert_eq!(
            state.search(Searched::Queries).map(Search::as_str),
            Some("delete")
        );
    }

    #[test]
    fn a_fresh_search_over_the_trail_drops_a_visual_selection_being_built() {
        let mut state = State::default();
        state.log.selection.start(0);

        state.apply_search(Searched::Queries, Search::literal("delete"));

        assert!(!state.log.selection.is_active());
    }
}
