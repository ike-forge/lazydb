use super::*;
use ld_domain::contents::{Defined, Zoom};
use ld_domain::text::{Point, TextPage};

fn shown(lines: &[&str]) -> State {
    let mut state = State::default();
    state.contents.show_text(
        Defined::Relation(TableRef::new("shop", "orders")),
        TextPage::new(
            ld_domain::Engine::Postgres,
            lines.iter().map(|line| (*line).to_owned()).collect(),
        ),
    );
    state.focus_on(Panel::Contents);
    state.contents.zoom = Zoom::Results;
    state
}

#[test]
fn ddl_draws_as_text_under_a_title_naming_it() {
    let buffer = draw_state(
        50,
        8,
        &shown(&["CREATE TABLE shop.orders (", "    id uuid", ");"]),
    );

    assert!(
        row(&buffer, 0).contains("DDL of shop.orders (3 lines)"),
        "{}",
        row(&buffer, 0)
    );
    assert!(row(&buffer, 1).starts_with("│CREATE TABLE shop.orders ("));
    assert!(row(&buffer, 2).starts_with("│    id uuid "));
}

#[test]
fn a_long_line_scrolls_sideways_to_the_cursor() {
    let mut state = shown(&["0123456789abcdefghijklmnopqrstuvwxyz0123456789"]);
    state.contents.go_to_point(Point::new(0, 45));

    let buffer = draw_state(40, 8, &state);

    assert!(
        row(&buffer, 1).starts_with("│89abcdefghij"),
        "{}",
        row(&buffer, 1)
    );
}

#[test]
fn the_cursors_character_wears_the_cell_highlight() {
    let mut state = shown(&["CREATE TABLE"]);
    state.contents.go_to_point(Point::new(0, 7));
    let buffer = draw_state(40, 8, &state);

    assert!(buffer[(8, 1)].modifier.contains(Modifier::REVERSED));
    assert!(!buffer[(9, 1)].modifier.contains(Modifier::REVERSED));
}
