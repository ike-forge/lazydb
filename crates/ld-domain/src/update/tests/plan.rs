use super::*;

const SCAN: &str = r#"[{"Plan": {
    "Node Type": "Seq Scan", "Relation Name": "orders", "Alias": "orders",
    "Startup Cost": 0.00, "Total Cost": 20.20, "Plan Rows": 1020, "Plan Width": 40
}}]"#;

fn explain(state: &mut State) -> Vec<Effect> {
    ctrl(state, Key::Char('p'))
}

fn on_cassandra(state: &mut State) {
    state.config.connections.insert(
        0,
        ConnectionConfig {
            target: crate::config::Target::Cassandra(crate::config::CassandraTarget::at(&[
                "10.0.0.1:9042",
            ])),
            ..ConnectionConfig::named(ConnectionName::try_new("local").expect("a valid name"))
        },
    );
}

#[test]
fn ctrl_p_asks_for_the_plan_of_the_statement_and_runs_nothing() {
    let mut state = editing("SELECT * FROM shop.orders");

    let effects = explain(&mut state);

    let query = state
        .contents
        .outstanding()
        .expect("the panel is waiting on the plan");
    assert_eq!(
        effects,
        vec![
            Effect::ExecutePaged {
                conn: current_conn(&state),
                query,
                stmt: Box::new(Statement::typed(
                    crate::Engine::Postgres,
                    "EXPLAIN (FORMAT JSON) SELECT * FROM shop.orders"
                )),
                page_size: crate::config::PageSize::try_new(200).expect("in range"),
                cursor: None,
            },
            Effect::RecordHistory(Box::new(Statement::typed(
                crate::Engine::Postgres,
                "EXPLAIN (FORMAT JSON) SELECT * FROM shop.orders"
            ))),
        ],
        "no `SaveHistory`: the statement did not run"
    );
    assert_eq!(state.focus(), Panel::Contents);
}

#[test]
fn the_plan_lands_as_one_row_per_node() {
    let mut state = editing("SELECT * FROM shop.orders");
    explain(&mut state);

    answer_plan(&mut state, SCAN);

    let ContentsState::Loaded { subject, page, .. } = state.contents.state() else {
        panic!("the plan is shown");
    };
    assert_eq!(
        *subject,
        Subject::Plan(
            "SELECT * FROM shop.orders".to_owned(),
            crate::plan::Analysis::Estimated
        )
    );
    assert_eq!(page.page().columns, crate::plan::COLUMNS);
    assert_eq!(
        page.value(0, 0),
        Some(&Value::Text("Seq Scan on orders".to_owned()))
    );
}

#[test]
fn an_answer_that_is_no_plan_fails_in_the_panel() {
    let mut state = editing("SELECT * FROM shop.orders");
    explain(&mut state);

    answer_plan(&mut state, "not a plan");

    assert!(matches!(
        state.contents.state(),
        ContentsState::Failed { error, .. } if error.starts_with("the plan could not be read")
    ));
}

#[test]
fn refreshing_a_plan_asks_for_it_again() {
    let mut state = editing("SELECT * FROM shop.orders");
    explain(&mut state);
    answer_plan(&mut state, SCAN);

    let effects = press(&mut state, Key::Char('r'));

    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::ExecutePaged { stmt, .. }
                if stmt.sql == "EXPLAIN (FORMAT JSON) SELECT * FROM shop.orders"
        )),
        "{effects:?}"
    );
}

#[test]
fn a_statement_that_already_explains_runs_as_typed() {
    let mut state = editing("EXPLAIN SELECT * FROM shop.orders");

    explain(&mut state);

    assert!(matches!(
        state.contents.state(),
        ContentsState::Loading { subject: Subject::Typed(sql), .. }
            if sql == "EXPLAIN SELECT * FROM shop.orders"
    ));
}

#[test]
fn cassandra_has_no_plans_and_says_so() {
    let mut state = editing("SELECT * FROM shop.orders");
    on_cassandra(&mut state);

    let effects = explain(&mut state);

    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(
        toasted(&state),
        Some((Severity::Info, "Cassandra has no query plans"))
    );
    assert_eq!(state.focus(), Panel::Queries);
}

#[test]
fn ctrl_p_walks_an_open_completion_back_instead() {
    let mut state = editing("SELECT * FROM shop.o");
    ctrl(&mut state, Key::Char('n'));
    assert!(state.queries.completion().is_some(), "ctrl-n opens one");

    let effects = explain(&mut state);

    assert!(effects.is_empty(), "{effects:?}");
    assert_eq!(state.focus(), Panel::Queries);
}

fn graph_selected(state: &State) -> Option<crate::plan::Placed> {
    match crate::view::view_model(state).panels[2].body.clone() {
        crate::view::PanelBody::Graph { boxes, .. } => state
            .contents
            .plan_node()
            .and_then(|node| boxes.get(node).copied()),
        other => panic!("the graph is drawn, not {other:?}"),
    }
}

#[test]
fn t_toggles_the_plan_between_its_tree_and_its_graph() {
    let mut state = planned();
    assert!(matches!(
        crate::view::view_model(&state).panels[2].body,
        crate::view::PanelBody::Grid { .. }
    ));

    press(&mut state, Key::Char('t'));
    assert!(graph_selected(&state).is_some(), "the root is selected");

    press(&mut state, Key::Char('t'));
    assert_eq!(state.contents.plan_view(), crate::contents::PlanView::Tree);
}

#[test]
fn h_and_l_walk_the_graph_to_a_parent_and_a_first_child() {
    let mut state = planned();
    press(&mut state, Key::Char('t'));

    press(&mut state, Key::Char('j'));
    press(&mut state, Key::Char('j'));
    assert_eq!(state.contents.plan_node(), Some(2), "j walks depth-first");

    press(&mut state, Key::Char('l'));
    assert_eq!(state.contents.plan_node(), Some(3));

    press(&mut state, Key::Char('h'));
    press(&mut state, Key::Char('h'));
    assert_eq!(state.contents.plan_node(), Some(0));
    assert_eq!(
        graph_selected(&state),
        Some(crate::plan::Placed {
            x: 0,
            y: 0,
            width: 16
        })
    );
}

#[test]
fn the_view_survives_a_refresh_and_t_means_nothing_over_rows() {
    let mut state = planned();
    press(&mut state, Key::Char('t'));
    press(&mut state, Key::Char('r'));
    answer_plan(&mut state, SCAN);
    assert!(graph_selected(&state).is_some());

    let mut rows = contents_state();
    let before = crate::view::view_model(&rows);
    press(&mut rows, Key::Char('t'));
    assert_eq!(crate::view::view_model(&rows), before);
}

fn writable(state: &mut State) {
    if let ConnectionState::Connected(connection) = &mut state.connection {
        connection.posture = Posture::Writable;
    }
}

fn planned_for(sql: &str) -> State {
    let mut state = editing(sql);
    ctrl(&mut state, Key::Char('p'));
    answer_plan(&mut state, SCAN);
    state
}

#[test]
fn a_asks_before_analyzing_and_y_runs_the_statement_for_real() {
    let mut state = planned();

    let effects = press(&mut state, Key::Char('a'));
    assert!(effects.is_empty(), "nothing runs before the answer");
    assert!(matches!(
        &state.overlay,
        Some(Overlay::Analyze(prompt)) if !prompt.writes
    ));

    let effects = press(&mut state, Key::Char('y'));

    assert!(state.overlay.is_none());
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::ExecutePaged { stmt, .. }
                if stmt.sql == "EXPLAIN (ANALYZE, FORMAT JSON) SELECT * FROM shop.orders"
        )),
        "{effects:?}"
    );
    assert!(matches!(
        state.contents.state(),
        ContentsState::Loading {
            subject: Subject::Plan(_, crate::plan::Analysis::Analyzed),
            ..
        }
    ));
}

#[test]
fn n_answers_the_question_without_running_anything() {
    let mut state = planned();
    press(&mut state, Key::Char('a'));

    let effects = press(&mut state, Key::Char('n'));

    assert!(effects.is_empty());
    assert!(state.overlay.is_none());
    assert!(state.contents.plan().is_some(), "the plan is still shown");
}

#[test]
fn a_write_is_refused_on_a_read_only_connection_without_asking() {
    let mut state = planned_for("DELETE FROM shop.orders WHERE id = 7");

    let effects = press(&mut state, Key::Char('a'));

    assert!(effects.is_empty());
    assert!(
        matches!(&state.overlay, Some(Overlay::Message(message)) if message.title == "Read-only connection"),
        "{:?}",
        state.overlay
    );
    let Outcome::Rejected { reason } = state.log.entries().last().unwrap().outcome() else {
        panic!("the refusal is on the trail");
    };
    assert!(reason.contains("read-only"), "{reason}");
}

#[test]
fn a_write_on_a_writable_connection_is_asked_about_as_one() {
    let mut state = planned_for("DELETE FROM shop.orders WHERE id = 7");
    writable(&mut state);

    press(&mut state, Key::Char('a'));

    assert!(matches!(
        &state.overlay,
        Some(Overlay::Analyze(prompt)) if prompt.writes
    ));
}

#[test]
fn the_graph_asks_for_frames_until_it_is_left_or_covered() {
    let mut state = planned();
    // `ctrl-p` left Queries, whose slide is not this test's.
    state.slide = None;
    assert!(!state.animating(), "the tree does not move");

    press(&mut state, Key::Char('t'));
    assert!(state.animating());
    update(&mut state, Msg::Frame);
    update(&mut state, Msg::Frame);
    assert_eq!(state.contents.clock(), 2);

    press(&mut state, Key::Char('a'));
    assert!(!state.animating(), "a modal covers it");
    press(&mut state, Key::Char('n'));

    state.config.motion = crate::config::Motion::Off;
    assert!(!state.animating());
}

#[test]
fn reopening_the_graph_replays_its_reveal() {
    let mut state = planned();
    press(&mut state, Key::Char('t'));
    update(&mut state, Msg::Frame);

    press(&mut state, Key::Char('t'));
    press(&mut state, Key::Char('t'));

    assert_eq!(state.contents.clock(), 0);
}

fn analyzing() -> State {
    let mut state = planned();
    state.now = Stamp::from_unix(100);
    press(&mut state, Key::Char('a'));
    press(&mut state, Key::Char('y'));
    state
}

fn watches(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Watch { .. }))
        .count()
}

#[test]
fn an_analysis_keeps_the_estimate_on_screen_as_a_graph_while_it_runs() {
    let state = analyzing();

    assert!(state.contents.running().is_some());
    assert!(state.contents.plan().is_some());
    assert_eq!(
        state.contents.plan_view(),
        crate::contents::PlanView::Tree,
        "the tree comes back once it lands"
    );
    assert!(matches!(
        crate::view::view_model(&state).panels[2].body,
        crate::view::PanelBody::Graph { .. }
    ));
}

#[test]
fn a_running_analysis_asks_what_it_waits_on_once_a_second() {
    let mut state = analyzing();

    assert_eq!(
        watches(&update(&mut state, Msg::Tick(Stamp::from_unix(100)))),
        1
    );
    assert_eq!(
        watches(&update(&mut state, Msg::Tick(Stamp::from_unix(101)))),
        0,
        "the first answer is still owed"
    );

    let query = state.contents.outstanding().expect("running");
    update(
        &mut state,
        Msg::Waited {
            query,
            wait: Ok(Some(crate::plan::Wait {
                kind: "IO".to_owned(),
                event: "DataFileRead".to_owned(),
            })),
        },
    );
    assert_eq!(
        watches(&update(&mut state, Msg::Tick(Stamp::from_unix(102)))),
        1
    );

    let title = crate::view::view_model(&state).panels[2].title.tabs()[0]
        .segments()
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<String>();
    assert!(title.ends_with(" · 2s · IO: DataFileRead"), "{title}");
}

#[test]
fn a_failed_question_stops_the_questions_but_not_the_timer() {
    let mut state = analyzing();
    update(&mut state, Msg::Tick(Stamp::from_unix(100)));
    let query = state.contents.outstanding().expect("running");

    update(
        &mut state,
        Msg::Waited {
            query,
            wait: Err(DbError::Unreachable("refused".to_owned())),
        },
    );

    assert_eq!(
        watches(&update(&mut state, Msg::Tick(Stamp::from_unix(105)))),
        0
    );
    assert!(state.contents.running().is_some());
}

#[test]
fn the_analyzed_plan_reveals_itself_again() {
    let mut state = analyzing();
    for _ in 0..crate::plan::SETTLED_FRAMES {
        update(&mut state, Msg::Frame);
    }

    answer_plan(&mut state, JOIN_PLAN);

    assert!(state.contents.running().is_none());
    assert_eq!(state.contents.clock(), 0);
    assert!(state.contents.plan().is_some());
}

#[test]
fn a_failed_analysis_drops_the_estimate() {
    let mut state = analyzing();
    let query = state.contents.outstanding().expect("running");

    update(
        &mut state,
        Msg::Failed {
            query,
            error: DbError::Invalid("boom".to_owned()),
            took: std::time::Duration::ZERO,
        },
    );

    assert!(state.contents.plan().is_none());
    assert!(!state.contents.shows_graph());
}

#[test]
fn a_plain_explain_does_not_run_a_timer() {
    let mut state = planned();

    assert_eq!(
        watches(&update(&mut state, Msg::Tick(Stamp::from_unix(5)))),
        0
    );
    assert!(state.contents.running().is_none());
}

#[test]
fn r_on_an_analyzed_plan_asks_before_running_it_again() {
    let mut state = analyzing();
    answer_plan(&mut state, JOIN_PLAN);

    let effects = press(&mut state, Key::Char('r'));

    assert!(effects.is_empty(), "{effects:?}");
    assert!(matches!(&state.overlay, Some(Overlay::Analyze(prompt)) if !prompt.writes));

    let effects = press(&mut state, Key::Char('y'));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::ExecutePaged { stmt, .. } if stmt.sql.starts_with("EXPLAIN (ANALYZE")
    )));
}

#[test]
fn r_on_an_estimated_plan_reruns_without_asking() {
    let mut state = planned();

    let effects = press(&mut state, Key::Char('r'));

    assert!(state.overlay.is_none());
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::ExecutePaged { .. }))
    );
}

#[test]
fn a_nodes_label_is_inspected_and_copied_without_the_tree() {
    let mut state = planned();
    state.geometry = state
        .geometry
        .with_inspector(12, 0, crate::viewport::Span::default());
    press(&mut state, Key::Down);

    let Some(crate::inspect::Inspected::Row { values, .. }) =
        crate::update::inspection(&state).map(|inspector| inspector.inspected().clone())
    else {
        panic!("a row is inspected");
    };
    assert_eq!(values[0], Value::Text("Seq Scan on orders o".to_owned()));

    state.contents.mode = crate::contents::SelectionMode::Cell;
    assert_eq!(
        super::super::yank::contents(&state).as_deref(),
        Some("Seq Scan on orders o")
    );
}

/// The graph up in a panel 20 wide and 5 tall: the join is 11 lines tall.
fn graphed() -> State {
    let mut state = planned();
    state.geometry = Geometry::new([5, 5, 5, 1], 0, 0)
        .with_grid_width(20)
        .with_inspector(12, 0, Span::default());
    press(&mut state, Key::Char('t'));
    state
}

fn roll_graph(state: &mut State, direction: Wheel) {
    point(
        state,
        Pointer::Wheel {
            panel: Panel::Contents,
            direction,
        },
    );
}

fn in_view(state: &State, node: usize) -> bool {
    let placed = crate::plan::Layout::of(state.contents.plan().expect("a plan")).boxes[node];
    let pan = state.contents.pan;

    pan.left <= placed.x
        && placed.x + placed.width.min(20) <= pan.left + 20
        && pan.top <= placed.y
        && placed.y + crate::plan::BOX_H <= pan.top + 5
}

#[test]
fn a_click_on_a_box_selects_its_node_and_opens_its_details() {
    let mut state = graphed();
    state.focus_on(Panel::Queries);

    point(
        &mut state,
        Pointer::Click(Click::Node {
            panel: Panel::Contents,
            node: 2,
        }),
    );

    assert_eq!(state.focus(), Panel::Contents);
    assert_eq!(state.contents.plan_node(), Some(2));
    let Some(Overlay::Inspect(inspector)) = &state.overlay else {
        panic!("the details open, not {:?}", state.overlay);
    };
    let Inspected::Row { values, .. } = inspector.inspected() else {
        panic!("a row is inspected");
    };
    assert_eq!(values[0], Value::Text("Hash".to_owned()));
}

#[test]
fn a_click_on_a_box_from_a_graph_no_longer_drawn_opens_nothing() {
    let mut state = graphed();
    press(&mut state, Key::Char('t'));

    point(
        &mut state,
        Pointer::Click(Click::Node {
            panel: Panel::Contents,
            node: 2,
        }),
    );

    assert!(state.overlay.is_none());
    assert_eq!(state.contents.plan_node(), Some(0));
}

#[test]
fn the_wheel_pans_the_graph_and_stops_at_its_edges() {
    let mut state = graphed();
    assert_eq!(state.contents.pan, crate::plan::Pan::ORIGIN);

    roll_graph(&mut state, Wheel::Down);
    assert_eq!(state.contents.pan.top, WHEEL_ROWS);
    for _ in 0..5 {
        roll_graph(&mut state, Wheel::Down);
    }
    assert_eq!(
        state.contents.pan.top,
        11 - 5,
        "the last line sits at the bottom"
    );

    roll_graph(&mut state, Wheel::Right);
    assert!(state.contents.pan.left > 0);
    for _ in 0..50 {
        roll_graph(&mut state, Wheel::Right);
    }
    let width = crate::plan::Layout::of(state.contents.plan().expect("a plan")).width;
    assert_eq!(state.contents.pan.left, width - 20);

    for _ in 0..50 {
        roll_graph(&mut state, Wheel::Left);
        roll_graph(&mut state, Wheel::Up);
    }
    assert_eq!(state.contents.pan, crate::plan::Pan::ORIGIN);
    assert_eq!(state.contents.plan_node(), Some(0), "the selection stays");
}

#[test]
fn a_key_after_the_wheel_brings_the_selection_back_into_view() {
    let mut state = graphed();
    for _ in 0..5 {
        roll_graph(&mut state, Wheel::Down);
    }
    assert!(!in_view(&state, 1), "the wheel left the selection behind");

    press(&mut state, Key::Char('l'));

    assert_eq!(state.contents.plan_node(), Some(1));
    assert!(in_view(&state, 1), "{:?}", state.contents.pan);
}

#[test]
fn opening_the_graph_on_a_deep_node_brings_it_into_view() {
    let mut state = graphed();
    press(&mut state, Key::Char('t'));
    press(&mut state, Key::Char('G'));
    assert_eq!(state.contents.plan_node(), Some(3));

    press(&mut state, Key::Char('t'));

    assert!(in_view(&state, 3), "{:?}", state.contents.pan);
}
