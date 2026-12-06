use super::*;
use crate::text::{Point, Visual};

/// The cursor on `shop.orders` in Objects; Results not yet read.
fn on_orders() -> State {
    let mut state = browsing_tables(&[("shop", &["orders"])]);
    press(&mut state, Key::Char('l'));
    press(&mut state, Key::Char('j'));
    state
}

fn shown() -> State {
    let mut state = on_orders();
    press(&mut state, Key::Char('D'));
    state
}

fn at(state: &State) -> Point {
    state.contents.point().expect("text is shown")
}

#[test]
fn big_d_shows_the_tables_ddl_in_results_and_focuses_it() {
    let state = shown();

    assert_eq!(state.focus(), Panel::Contents);
    let page = state.contents.text().expect("text is shown");
    assert_eq!(
        page.whole(),
        "CREATE TABLE shop.orders (\n    id uuid,\n    created_at timestamp,\n    CONSTRAINT orders_pkey PRIMARY KEY (id, created_at)\n);\n\nCOMMENT ON TABLE shop.orders IS 'fixture';"
    );
    assert!(matches!(
        crate::view::view_model(&state).panels[2].body,
        crate::view::PanelBody::Text { .. }
    ));
}

#[test]
fn big_d_on_a_schema_shows_the_whole_schema() {
    let mut state = browsing_tables(&[("shop", &["orders", "carts"])]);

    press(&mut state, Key::Char('D'));

    let page = state.contents.text().expect("text is shown");
    let whole = page.whole();
    assert!(whole.starts_with("CREATE SCHEMA shop;\n"), "{whole}");
    assert!(whole.contains("CREATE TABLE shop.carts ("));
    assert!(whole.contains("CREATE TABLE shop.orders ("));
}

#[test]
fn big_d_from_structure_shows_what_structure_shows() {
    let mut state = on_orders();
    state.focus_on(Panel::Structure);

    press(&mut state, Key::Char('D'));

    assert!(state.contents.text().is_some());
}

#[test]
fn y_copies_the_cursors_line_and_big_y_the_whole_text() {
    let mut state = shown();
    press(&mut state, Key::Char('j'));

    let effects = press(&mut state, Key::Char('y'));
    assert_eq!(yanked(&effects), Some("    id uuid,"));

    let effects = press(&mut state, Key::Char('Y'));
    assert_eq!(
        yanked(&effects).map(|text| text.lines().count()),
        Some(state.contents.text().expect("shown").len())
    );
}

#[test]
fn v_selects_characters_from_where_it_was_pressed() {
    let mut state = shown();
    press(&mut state, Key::Char('w'));
    press(&mut state, Key::Char('w'));
    assert_eq!(at(&state), Point::new(0, 13));
    press(&mut state, Key::Char('v'));
    press(&mut state, Key::Char('w'));
    press(&mut state, Key::Char('w'));
    press(&mut state, Key::Char('l'));
    press(&mut state, Key::Char('l'));
    press(&mut state, Key::Char('l'));
    press(&mut state, Key::Char('l'));
    press(&mut state, Key::Char('l'));

    let effects = press(&mut state, Key::Char('y'));

    assert_eq!(yanked(&effects), Some("shop.orders"));
    assert_eq!(
        state.contents.text().map(crate::text::TextPage::visual),
        Some(Visual::Off),
        "a yank ends the selection"
    );
    assert_eq!(
        at(&state),
        Point::new(0, 13),
        "the cursor goes to its start"
    );
}

#[test]
fn big_v_selects_whole_lines_and_g_reaches_the_end() {
    let mut state = shown();
    press(&mut state, Key::Char('j'));
    press(&mut state, Key::Char('V'));
    press(&mut state, Key::Char('j'));

    let effects = press(&mut state, Key::Char('y'));

    assert_eq!(
        yanked(&effects),
        Some("    id uuid,\n    created_at timestamp,")
    );

    press(&mut state, Key::Char('G'));
    assert_eq!(at(&state).line, 6);
    press(&mut state, Key::Char('g'));
    assert_eq!(at(&state).line, 0);
}

#[test]
fn esc_ends_the_selection_before_anything_else() {
    let mut state = shown();
    press(&mut state, Key::Char('V'));

    press(&mut state, Key::Escape);

    assert_eq!(state.focus(), Panel::Contents);
    assert_eq!(
        state.contents.text().map(crate::text::TextPage::visual),
        Some(Visual::Off)
    );
}

#[test]
fn dollar_and_zero_go_to_the_line_ends() {
    let mut state = shown();
    press(&mut state, Key::Char('$'));
    assert_eq!(at(&state), Point::new(0, 25));
    press(&mut state, Key::Char('0'));
    assert_eq!(at(&state), Point::new(0, 0));
}

#[test]
fn the_grids_keys_do_nothing_over_text() {
    let state = shown();

    for key in ['a', 'e', 'd', 'i', 'm', 'p', 'P', 's', 'f', 'c', 't'] {
        let mut after = state.clone();
        let effects = press(&mut after, Key::Char(key));
        assert!(effects.is_empty(), "{key}: {effects:?}");
        assert_eq!(
            crate::view::view_model(&after),
            crate::view::view_model(&state),
            "{key}"
        );
    }
}

#[test]
fn a_search_lands_on_the_hit() {
    let mut state = shown();
    search_for(&mut state, "timestamp");

    assert_eq!(at(&state), Point::new(2, 15));
}

#[test]
fn r_rebuilds_from_the_catalog_and_keeps_the_cursor() {
    let mut state = shown();
    press(&mut state, Key::Char('j'));
    press(&mut state, Key::Char('l'));

    let effects = press(&mut state, Key::Char('r'));

    assert!(effects.is_empty(), "nothing is asked of the server");
    assert_eq!(at(&state), Point::new(1, 1));
}

#[test]
fn zero_inside_a_line_goes_to_its_start() {
    let mut state = shown();
    press(&mut state, Key::Char('j'));
    press(&mut state, Key::Char('w'));
    assert_eq!(at(&state), Point::new(1, 4));
    press(&mut state, Key::Char('0'));
    assert_eq!(at(&state), Point::new(1, 0));
}
