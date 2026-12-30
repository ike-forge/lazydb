//! Mouse wheel and clicks.

use crate::model::Key;
use crate::overlay::Overlay;
use crate::panel::Panel;
use crate::pointer::{Click, Held, Mark, Pointer, Press, Wheel};
use crate::queries::QueriesTab;
use crate::state::State;

use super::inspect::open_inspector;
use super::{
    Effect, Side, activate, axes, escape, graph_room, open_filter, overlay_key, panel_scroll,
    row_count, scroll_len, show_tab, step_column,
};

/// Rows per notch, in the panel's own unit. Three is what terminals settled on.
pub(super) const WHEEL_ROWS: usize = 3;
/// Cells per sideways notch over the graph: a cell is half as wide as tall.
const WHEEL_COLUMNS: usize = 2 * WHEEL_ROWS;

/// Every gesture decomposes into an existing binding.
pub(super) fn handle_pointer(state: &mut State, pointer: Pointer) -> Vec<Effect> {
    state.mark_dirty();

    // Modal: the dismissing click is spent. Through `escape` so a prompt
    // restores `previous`.
    if state.overlay.is_some() {
        match pointer {
            Pointer::Click(_) => {
                state.held = None;
                escape(state);
            }
            Pointer::Hold(press) => state.held = Some(Held { press, over: true }),
            Pointer::Drag(over) => {
                if let Some(held) = &mut state.held {
                    held.over = over == Some(held.press);
                }
            }
            Pointer::Release(over) => {
                if let Some(held) = state.held.take()
                    && over == Some(held.press)
                {
                    let key = match held.press {
                        Press::Key(key) => key,
                        Press::Export(button) => {
                            if let Some(Overlay::Export(form)) = &mut state.overlay
                                && form.confirm().is_none()
                            {
                                form.focus_button(button);
                            }
                            Key::Enter
                        }
                    };
                    return overlay_key(state, key).unwrap_or_default();
                }
            }
            Pointer::Field(field) => {
                state.held = None;
                if let Some(Overlay::Export(form)) = &mut state.overlay
                    && form.confirm().is_none()
                {
                    form.press(field);
                }
            }
            Pointer::Modal => state.held = None,
            // Lists and documents scroll; questions do not.
            Pointer::Wheel { direction, .. } => {
                if scrolls(state.overlay.as_ref()) {
                    let key = match direction {
                        Wheel::Down => Key::Down,
                        Wheel::Up => Key::Up,
                        Wheel::Left | Wheel::Right => return Vec::new(),
                    };
                    for _ in 0..WHEEL_ROWS {
                        overlay_key(state, key);
                    }
                }
            }
        }
        return Vec::new();
    }

    match pointer {
        Pointer::Click(click) => click_at(state, click),
        // Drawn only with a modal, so one arriving without is a stale frame's.
        Pointer::Hold(_)
        | Pointer::Drag(_)
        | Pointer::Release(_)
        | Pointer::Field(_)
        | Pointer::Modal => {
            state.held = None;
            Vec::new()
        }
        Pointer::Wheel { panel, direction } => {
            wheel(state, panel, direction);
            Vec::new()
        }
    }
}

fn scrolls(overlay: Option<&Overlay>) -> bool {
    matches!(
        overlay,
        Some(
            Overlay::Commands(_)
                | Overlay::Diagnostics(_)
                | Overlay::Inspect(_)
                | Overlay::Themes { .. }
                | Overlay::Connections { .. }
                | Overlay::History(_)
                | Overlay::Commit(_)
        )
    )
}

/// Neither focuses nor moves the selection: a keypress returns you. Sideways
/// over a grid is the exception, as `h` and `l`: its columns follow their
/// cursor.
pub(super) fn wheel(state: &mut State, panel: Panel, direction: Wheel) {
    if panel == Panel::Contents
        && let Some((layout, room)) = graph_room(state)
    {
        let (rows, columns) = (WHEEL_ROWS.cast_signed(), WHEEL_COLUMNS.cast_signed());
        let (columns, rows) = match direction {
            Wheel::Up => (0, -rows),
            Wheel::Down => (0, rows),
            Wheel::Left => (-columns, 0),
            Wheel::Right => (columns, 0),
        };
        state.contents.pan.shift(columns, rows, &layout, room);
        return;
    }

    let len = scroll_len(state, panel);
    let height = state.geometry.height(panel);

    if panel == Panel::Queries && state.queries.tab() == QueriesTab::Sql {
        match direction {
            Wheel::Up => state.queries.wheel(false, WHEEL_ROWS, height),
            Wheel::Down => state.queries.wheel(true, WHEEL_ROWS, height),
            Wheel::Left | Wheel::Right => {}
        }
        return;
    }

    let side = match direction {
        Wheel::Left => Side::Left,
        Wheel::Right => Side::Right,
        Wheel::Up | Wheel::Down => {
            let Some(scroll) = panel_scroll(state, panel) else {
                return;
            };
            for _ in 0..WHEEL_ROWS {
                match direction {
                    Wheel::Down => scroll.down(len, height),
                    _ => scroll.up(),
                }
            }
            return;
        }
    };

    if panel == Panel::Contents && !state.contents.shows_graph() {
        step_column(state, side);
    }
}

pub(super) fn click_at(state: &mut State, click: Click) -> Vec<Effect> {
    state.focus_on(click.panel());

    // A press names one row, so the range would make the next `y` lie.
    for axis in axes(state, click.panel()).into_iter().flatten() {
        axis.selection.clear();
    }

    let (panel, row, column) = match click {
        Click::Row { panel, row, column } => (panel, Some(row), column),
        Click::Column { panel, column } => (panel, None, Some(column)),
        // A mark names its own column, so it acts whatever the grid's mode.
        Click::Mark {
            panel,
            column,
            mark,
        } => {
            if panel == Panel::Contents && column < state.contents.column_count() {
                state
                    .contents
                    .column
                    .go_to(column, state.contents.column_count());

                match mark {
                    Mark::Sort => state.contents.cycle_sort(column),
                    Mark::Filter => open_filter(state),
                }
            }
            return Vec::new();
        }
        // Clicking is a commitment: the node's details open, as `⏎`.
        Click::Node { node, .. } => {
            if state.contents.shows_graph() && state.contents.select_plan_node(node) {
                open_inspector(state);
            }
            return Vec::new();
        }
        Click::Tab { panel, tab } => {
            show_tab(state, panel, tab);
            return Vec::new();
        }
        Click::Text(position) => {
            // The strip may have changed tabs since the frame was drawn.
            if state.queries.tab() == QueriesTab::Sql {
                state.queries.edit_at(position);
            }
            return Vec::new();
        }
        // A press on the frame around the buffer is `4` then `⏎`.
        Click::Panel(Panel::Queries) => {
            state.queries.start_editing();
            return Vec::new();
        }
        Click::Panel(_) => return Vec::new(),
    };

    // Neither cursor changes the selection mode; only `m` does.
    if let Some(column) = column {
        let columns = state.contents.column_count();
        if panel == Panel::Contents && column < columns {
            state.contents.column.go_to(column, columns);
        }
    }

    let Some(row) = row else {
        return Vec::new();
    };
    let len = row_count(state, panel);

    // The map describes the previous frame: a row gone since is dropped, not
    // clamped, or Tables would read a table nobody pointed at.
    if row >= len {
        return Vec::new();
    }

    match panel {
        Panel::Objects => {
            state.move_tree_cursor(row);
            activate(state)
        }
        Panel::Contents => {
            state.contents.cursor.go_to(row, len);
            Vec::new()
        }
        // The viewport follows on `Msg::Measured`: only the renderer knows how
        // the row wrapped.
        Panel::Structure => {
            state.ddl.cursor.go_to(row, len);
            Vec::new()
        }
        Panel::Queries => Vec::new(),
    }
}
