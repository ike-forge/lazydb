//! Formatting, highlighting and completion.

use super::*;

fn ctrl(character: char) -> KeyPress {
    KeyPress::ctrl(Key::Char(character))
}

fn offered(state: &State) -> Vec<String> {
    state
        .queries
        .completion()
        .map(|completion| {
            completion
                .candidates()
                .iter()
                .map(|candidate| candidate.text.clone())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn ctrl_arrows_hop_words_and_take_the_popup_down() {
    let mut state = editing("SELECT * FROM shop.o");

    press_binding(&mut state, KeyPress::ctrl(Key::Left));
    assert_eq!(state.queries.buffer().offset(), 19);
    assert!(state.queries.completion().is_none());

    press_binding(&mut state, KeyPress::ctrl(Key::Left));
    press_binding(&mut state, KeyPress::ctrl(Key::Right));
    assert_eq!(state.queries.buffer().offset(), 18);
}

#[test]
fn ctrl_arrows_leave_a_closed_buffer_alone() {
    let mut state = editing("SELECT 1");
    press(&mut state, Key::Escape);

    press_binding(&mut state, KeyPress::ctrl(Key::Left));

    assert_eq!(state.queries.buffer().offset(), 8);
}

#[test]
fn ctrl_f_lays_the_buffer_out() {
    let mut state = editing("select * from shop.orders where id = 7");

    press_binding(&mut state, ctrl('f'));

    assert_eq!(
        state.queries.text(),
        "SELECT *\nFROM shop.orders\nWHERE id = 7"
    );
}

#[test]
fn ctrl_f_does_nothing_outside_queries() {
    let mut state = editing("select * from shop.orders");
    state.focus_on(Panel::Objects);

    press_binding(&mut state, ctrl('f'));

    assert_eq!(
        state.queries.text(),
        "select * from shop.orders",
        "the chord is the Queries member of the layer and inert elsewhere"
    );
}

#[test]
fn typing_a_prefix_offers_the_keyword_it_starts() {
    let mut state = editing("se");

    assert_eq!(offered(&state).first().map(String::as_str), Some("SELECT"));

    press(&mut state, Key::Char('l'));
    assert_eq!(offered(&state).first().map(String::as_str), Some("SELECT"));
}

#[test]
fn a_qualified_prefix_offers_that_namespaces_tables() {
    let state = editing("SELECT * FROM shop.o");

    assert_eq!(offered(&state), vec!["orders".to_owned()]);
}

#[test]
fn a_table_position_offers_tables_qualified_ahead_of_keywords() {
    let state = editing("SELECT * FROM ord");

    assert_eq!(
        offered(&state),
        vec!["shop.orders".to_owned(), "ORDER".to_owned()],
        "a table position wants a name before it wants grammar"
    );
}

#[test]
fn tab_accepts_what_is_offered_rather_than_moving_focus() {
    let mut state = editing("SELECT * FROM shop.o");

    press(&mut state, Key::Tab);

    assert_eq!(state.queries.text(), "SELECT * FROM shop.orders");
    assert_eq!(state.focus(), Panel::Queries, "focus stayed put");
}

#[test]
fn tab_still_walks_the_cycle_when_nothing_is_being_offered() {
    let mut state = editing("SELECT * FROM shop.orders");

    press(&mut state, Key::Tab);

    assert_eq!(
        state.focus(),
        Panel::Queries,
        "Queries' own second stop, not yet the next panel"
    );
    assert_eq!(state.queries.tab(), QueriesTab::Logs);
}

#[test]
fn escape_takes_the_popup_down_before_it_leaves_the_editor() {
    let mut state = editing("SELECT * FROM shop.o");

    press(&mut state, Key::Escape);
    assert!(state.queries.completion().is_none());
    assert_eq!(
        state.focus(),
        Panel::Queries,
        "the panel is still the way in"
    );

    press(&mut state, Key::Escape);
    assert!(!state.takes_text(), "the next escape closes the buffer");

    press(&mut state, Key::Escape);
    assert_eq!(
        state.focus(),
        Panel::Objects,
        "and escape is still the way out"
    );
}

#[test]
fn a_motion_takes_the_popup_down() {
    let mut state = editing("SELECT * FROM shop.o");

    press(&mut state, Key::Left);

    assert!(state.queries.completion().is_none());
}

#[test]
fn the_arrows_walk_the_popup_while_one_is_up() {
    let mut state = editing("SELECT * FROM s");

    press(&mut state, Key::Down);
    assert_eq!(
        state.queries.completion().expect("still up").selected(),
        1,
        "the popup takes the key the cursor would otherwise have"
    );

    press(&mut state, Key::Up);
    assert_eq!(state.queries.completion().expect("still up").selected(), 0);

    press(&mut state, Key::Left);
    assert!(
        state.queries.completion().is_none(),
        "a horizontal arrow is still a motion, and a motion still \
         takes the popup down"
    );
}

#[test]
fn ctrl_n_raises_a_popup_and_then_walks_it() {
    let mut state = editing("SELECT * FROM s");
    // Takes the popup down without leaving the word.
    press(&mut state, Key::End);
    assert!(state.queries.completion().is_none());

    press_binding(&mut state, ctrl('n'));
    let raised = state
        .queries
        .completion()
        .expect("s reaches a keyword and a namespace")
        .selected();
    assert_eq!(raised, 0);

    press_binding(&mut state, ctrl('n'));
    assert_eq!(
        state.queries.completion().expect("still up").selected(),
        1,
        "the second press walks the list it raised"
    );

    press_binding(&mut state, ctrl('p'));
    assert_eq!(state.queries.completion().expect("still up").selected(), 0);
}

#[test]
fn ctrl_space_offers_against_no_word() {
    let mut state = editing("SELECT * FROM shop.orders WHERE");
    press(&mut state, Key::Char(' '));
    press(&mut state, Key::Escape);
    assert!(state.queries.completion().is_none());

    press_binding(&mut state, ctrl(' '));
    assert!(
        state.queries.completion().is_some(),
        "asked for, the popup opens with nothing typed"
    );
}

#[test]
fn the_buffer_reaches_the_renderer_painted() {
    let state = editing("SELECT id");

    let crate::view::PanelBody::Editor { lines, .. } =
        crate::view::view_model(&state).panels[3].body.clone()
    else {
        panic!("Queries draws an editor");
    };

    assert_eq!(
        lines[0]
            .iter()
            .map(|segment| (segment.token, segment.text.clone()))
            .collect::<Vec<_>>(),
        vec![
            (Some(crate::style::Token::Keyword), "SELECT".to_owned()),
            (None, " ".to_owned()),
            (Some(crate::style::Token::Reference), "id".to_owned()),
        ]
    );
}

fn paste(state: &mut State, text: &str) -> Vec<Effect> {
    update(state, Msg::Paste(text.to_owned()))
}

#[test]
fn a_pasted_line_break_does_not_accept_a_completion() {
    let query = "SELECT *\nFROM shop.orders v\nINNER JOIN shop.users c ON c.id = v.id";
    let mut typed = editing("SELECT *");
    type_into(&mut typed, "\nFROM shop.orders v");
    assert!(
        offered(&typed).contains(&"VALUES".to_owned()),
        "the alias is a prefix of a keyword"
    );

    let mut state = editing("");
    paste(&mut state, query);

    assert_eq!(state.queries.text(), query);
    assert!(state.queries.completion().is_none());
}

#[test]
fn a_paste_lands_at_the_cursor_and_closes_the_popup() {
    let mut state = editing("se");
    press(&mut state, Key::Home);
    press(&mut state, Key::Char('s'));
    assert!(state.queries.completion().is_some());

    paste(&mut state, "a\nb");

    assert_eq!(state.queries.text(), "sa\nbse");
    assert!(state.queries.completion().is_none());
}

#[test]
fn a_paste_reads_every_line_ending_and_expands_tabs() {
    let mut state = editing("");

    paste(&mut state, "a\rb\r\nc\n\td\u{1b}");

    assert_eq!(state.queries.text(), "a\nb\nc\n    d");
}

#[test]
fn a_paste_outside_a_text_field_runs_no_commands() {
    let mut state = editing("SELECT 1");
    press(&mut state, Key::Escape);

    let effects = paste(&mut state, "q?d");

    assert!(effects.is_empty());
    assert!(state.overlay.is_none());
    assert_eq!(state.queries.text(), "SELECT 1");
}

#[test]
fn a_paste_into_a_prompt_stays_on_one_line_and_does_not_submit() {
    let mut state = browsing(&["shop"]);
    press(&mut state, Key::Char('/'));

    paste(&mut state, "sh\nop\n");

    let Some(Overlay::Search(prompt)) = &state.overlay else {
        panic!("the prompt is still open");
    };
    assert_eq!(prompt.query(), "sh op");
}
