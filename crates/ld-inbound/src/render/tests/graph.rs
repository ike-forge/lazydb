use super::*;
use ld_domain::config::MaxColumnWidth;
use ld_domain::contents::{PlanView, Zoom};
use ld_domain::model::{QueryId, Row};
use ld_domain::plan::Analysis;

const JOIN: &str = r#"[{"Plan": {
    "Node Type": "Hash Join", "Join Type": "Left",
    "Startup Cost": 1, "Total Cost": 100, "Plan Rows": 10, "Plan Width": 8,
    "Plans": [
        {"Node Type": "Seq Scan", "Relation Name": "orders", "Alias": "o",
         "Startup Cost": 0, "Total Cost": 60, "Plan Rows": 100, "Plan Width": 8},
        {"Node Type": "Hash",
         "Startup Cost": 0, "Total Cost": 30, "Plan Rows": 10, "Plan Width": 8,
         "Plans": [
            {"Node Type": "Index Scan", "Index Name": "customers_pkey",
             "Relation Name": "customers", "Alias": "customers",
             "Startup Cost": 0, "Total Cost": 30, "Plan Rows": 10, "Plan Width": 8}
         ]}
    ]
}}]"#;

fn graphed() -> State {
    let mut state = State::default();
    let query = QueryId::next();
    let sql = "SELECT * FROM shop.orders";
    state.contents.requested(
        query,
        Subject::Plan(sql.to_owned(), Analysis::Estimated),
        ld_domain::plan::explaining(ld_domain::Engine::Postgres, sql, Analysis::Estimated)
            .expect("Postgres plans"),
    );
    state.contents.page_ready(
        query,
        Page {
            columns: vec!["QUERY PLAN".to_owned()],
            rows: vec![Row {
                values: vec![Value::Json(JOIN.to_owned())],
            }],
            next: None,
            applied: None,
        },
        MaxColumnWidth::default(),
        QueryId::next,
    );
    state.contents.set_plan_view(PlanView::Graph);
    // Settled: frame 0 of the reveal shows only the leaves.
    state.config.motion = ld_domain::config::Motion::Off;
    state.focus_on(Panel::Contents);
    state.contents.zoom = Zoom::Results;
    state
}

#[test]
fn a_zoomed_plan_draws_its_graph() {
    let buffer = draw_state(70, 14, &graphed());
    let rows: Vec<String> = (0..14).map(|y| row(&buffer, y)).collect();

    assert_eq!(
        rows[1..12],
        [
            "│╭────────────────╮   ╭──────────────╮                               │",
            "││ Hash Left Join │   │ Seq Scan     │                               │",
            "││                │◄┳━┥ on orders o  │                               │",
            "││ 10 rows    10% │ ┃ │ 100 rows 60% │                               │",
            "│╰────────────────╯ ┃ ╰──────────────╯                               │",
            "│                   ┃                                                │",
            "│                   ┃ ╭──────────────╮   ╭───────────────────────────│",
            "│                   ┃ │ Hash         │   │ Index Scan                │",
            "│                   ┗─┤              │◄──┤ using customers_pkey on cu│",
            "│                     │ 10 rows   0% │   │ 10 rows                   │",
            "│                     ╰──────────────╯   ╰───────────────────────────│",
        ],
        "{rows:#?}"
    );
}

#[test]
fn the_graph_is_drawn_from_its_pan_and_never_past_its_edge() {
    for left in [6, 100] {
        let mut state = graphed();
        state.contents.pan = ld_domain::plan::Pan { left, top: 0 };

        let buffer = draw_state(70, 14, &state);
        assert_eq!(
            row(&buffer, 7),
            "│             ┃ ╭──────────────╮   ╭────────────────────────────────╮│",
            "pan {left}"
        );
        assert_eq!(
            row(&buffer, 9),
            "│             ┗─┤              │◄──┤ using customers_pkey on custo… ││"
        );
    }
}

#[test]
fn a_moving_graph_draws_rows_flowing_once_revealed() {
    let mut state = graphed();
    state.config.motion = ld_domain::config::Motion::On;
    for _ in 0..ld_domain::plan::SETTLED_FRAMES {
        state.contents.tick();
    }
    let drawn = |state: &ld_domain::state::State| -> String {
        let buffer = draw_state(70, 14, state);
        (0..14).map(|y| row(&buffer, y)).collect()
    };
    assert!(
        drawn(&state).contains("Hash Left Join"),
        "the root is revealed"
    );

    // Dots are sparser than these short edges: one passes within a few seconds.
    let flowed = (0..300).any(|_| {
        state.contents.tick();
        drawn(&state).contains('•')
    });

    assert!(flowed);
}
