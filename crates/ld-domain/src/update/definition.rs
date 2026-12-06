//! `D`: a schema's or relation's DDL as text in Results, and the keys that
//! walk and copy it.

use crate::contents::{Defined, TableRef};
use crate::feedback::Flash;
use crate::model::{Catalog, Key};
use crate::panel::Panel;
use crate::selection::Ranges;
use crate::state::State;
use crate::style::Severity;
use crate::text::TextPage;
use crate::tree::Node;

use super::{Effect, has_uncommitted};

/// The node under the tree cursor, which Structure also shows.
pub(super) fn show_definition(state: &mut State) {
    if !matches!(state.focus(), Panel::Objects | Panel::Structure) {
        return;
    }
    let Some(catalog) = state.schema() else {
        return;
    };
    let of = match state.tables.selected(catalog) {
        Some(Node::Schema { namespace, .. }) => Defined::Schema {
            name: namespace.name.clone(),
            kind: namespace.kind(),
        },
        Some(Node::Table { namespace, table }) => {
            Defined::Relation(TableRef::in_schema(namespace, &table.name))
        }
        Some(Node::Database { .. }) => {
            state.notify(Severity::Info, "DDL is per schema or table");
            return;
        }
        None => return,
    };
    if show(state, of) {
        state.focus_on(Panel::Contents);
    }
}

/// `r` over the text: the catalog may have been re-read since.
pub(super) fn regenerate(state: &mut State, of: Defined) {
    let point = state.contents.point();
    if show(state, of)
        && let Some(point) = point
    {
        state.contents.go_to_point(point);
    }
}

/// `false` where nothing was shown.
fn show(state: &mut State, of: Defined) -> bool {
    if has_uncommitted(state) {
        state.notify(
            Severity::Warning,
            "uncommitted edits, ctrl-s to commit them first",
        );
        return false;
    }
    let Some(catalog) = state.schema() else {
        return false;
    };
    let Some(lines) = lines(catalog, &of) else {
        state.notify(Severity::Warning, "no longer in the catalog");
        return false;
    };
    let page = TextPage::new(catalog.engine, lines);
    state.contents.show_text(of, page);
    true
}

fn lines(catalog: &Catalog, of: &Defined) -> Option<Vec<String>> {
    match of {
        Defined::Schema { name, .. } => {
            let schema = catalog.schemas.get(name)?;
            Some(crate::create::schema_statements(catalog.engine, schema))
        }
        Defined::Relation(table) => {
            let schema = catalog.schemas.get(&table.namespace)?;
            let relation = schema.tables.get(&table.table)?;
            Some(crate::create::statements(catalog.engine, schema, relation))
        }
    }
}

/// `None` leaves the key to the panel's ordinary bindings: motion, search,
/// `r`, `z`, focus. The grid's own keys are swallowed.
pub(super) fn text_key(state: &mut State, key: Key) -> Option<Vec<Effect>> {
    if state.focus() != Panel::Contents {
        return None;
    }
    let line = state.contents.cursor.index();
    let at = state.contents.point()?;
    let page = state.contents.text_mut()?;

    match key {
        Key::Char('h') | Key::Left => page.left(line),
        Key::Char('l') | Key::Right => page.right(line),
        Key::Char('0') => page.line_start(),
        Key::Char('$') => page.line_end(),
        Key::Char('w') => {
            if let Some(to) = page.next_word(at) {
                state.contents.go_to_point(to);
            }
        }
        Key::Char('b') => {
            if let Some(to) = page.previous_word(at) {
                state.contents.go_to_point(to);
            }
        }
        Key::Char('v') => page.toggle_chars(at),
        Key::Char('V') => page.toggle_lines(at),
        Key::Char('y') => return Some(yank(state)),
        Key::Char('Y') => return Some(yank_whole(state)),
        Key::Enter | Key::Char('a' | 'e' | 'd' | 'i' | 'm' | 'p' | 'P' | 's' | 'f' | 'c' | 't') => {
        }
        _ => return None,
    }
    Some(Vec::new())
}

/// The cursor lands on the selection's start, as vim's does.
fn yank(state: &mut State) -> Vec<Effect> {
    let (Some(at), Some(page)) = (state.contents.point(), state.contents.text()) else {
        return Vec::new();
    };
    let (text, stretch) = page.yanked(at);
    let start = match stretch {
        crate::text::Stretch::Chars { first, .. } => first,
        crate::text::Stretch::Lines { first, .. } => crate::text::Point::new(first, at.column),
    };
    if let Some(page) = state.contents.text_mut() {
        page.end_visual();
    }
    state.contents.go_to_point(start);
    copied(state, text, stretch.ranges())
}

fn yank_whole(state: &mut State) -> Vec<Effect> {
    let Some(page) = state.contents.text() else {
        return Vec::new();
    };
    let text = page.whole();
    let every = crate::selection::Range::new(0, page.len().saturating_sub(1));
    copied(state, text, Ranges::of(every))
}

fn copied(state: &mut State, text: String, lines: Ranges) -> Vec<Effect> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    state.flash = Some(Flash::lit(Panel::Contents, lines, Ranges::default()));
    vec![Effect::Yank(text)]
}

/// `esc`'s rung for the text: `false` when there was no selection.
pub(super) fn end_visual(state: &mut State) -> bool {
    state.focus() == Panel::Contents && state.contents.text_mut().is_some_and(TextPage::end_visual)
}
