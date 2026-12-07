//! How the server would run a statement: `ctrl-p` asks, the Results panel
//! draws the answer as a tree of nodes, one row each.

mod flow;
mod graph;

pub use graph::{BOX_H, Clock, Graph, Layout, Pan, Placed, Room, SETTLED_FRAMES, Veil};

use serde::Deserialize;

use crate::engine::Engine;
use crate::model::{Page, Row, Statement, Value};

/// Whether the server ran the statement to time it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Analysis {
    #[default]
    Estimated,
    /// `EXPLAIN ANALYZE`: the statement ran, writes included.
    Analyzed,
}

/// The statement that asks `engine` for `sql`'s plan; `None` where it has
/// none.
#[must_use]
pub fn explaining(engine: Engine, sql: &str, analysis: Analysis) -> Option<Statement> {
    let options = match analysis {
        Analysis::Estimated => "FORMAT JSON",
        Analysis::Analyzed => "ANALYZE, FORMAT JSON",
    };
    match engine {
        Engine::Postgres => Some(Statement::typed(
            engine,
            &format!("EXPLAIN ({options}) {sql}"),
        )),
        Engine::Cassandra => None,
    }
}

/// Already a request for a plan: wrapping it again is a syntax error.
#[must_use]
pub fn is_explain(sql: &str) -> bool {
    sql.split_whitespace()
        .next()
        .is_some_and(|verb| verb.eq_ignore_ascii_case("EXPLAIN"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub root: Node,
}

/// What a running statement waits on, as `pg_stat_activity` names it: `IO`
/// and `DataFileRead`, say. None while it computes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    pub kind: String,
    pub event: String,
}

/// Costs are in the planner's arbitrary units; `rows` is its estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// As `EXPLAIN`'s text format names it: `Hash Left Join`, `Index Scan`.
    pub operation: String,
    /// What it reads: `using orders_pkey on orders o`.
    pub detail: Option<String>,
    pub startup_cost: f64,
    pub total_cost: f64,
    pub rows: u64,
    pub width: u64,
    /// Only once analyzed.
    pub actual: Option<Actual>,
    pub children: Vec<Self>,
}

/// Over every loop: Postgres reports rows and time per loop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actual {
    pub rows: f64,
    pub loops: f64,
    pub ms: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("the server answered no plan")]
    Missing,
    #[error("the plan could not be read: {0}")]
    Unreadable(String),
}

pub const COLUMNS: [&str; 5] = ["node", "startup cost", "total cost", "rows", "width"];
pub const ANALYZED_COLUMNS: [&str; 3] = ["actual rows", "loops", "actual ms"];

impl Plan {
    /// Without what ran: shown again while it runs anew.
    #[must_use]
    pub fn estimate(mut self) -> Self {
        fn forget(node: &mut Node) {
            node.actual = None;
            node.children.iter_mut().for_each(forget);
        }
        forget(&mut self.root);
        self
    }

    /// `page` is the one-cell answer to [`explaining`]'s statement.
    ///
    /// # Errors
    ///
    /// [`PlanError::Missing`] when the page holds no text,
    /// [`PlanError::Unreadable`] when it is not a plan.
    pub fn from_page(engine: Engine, page: &Page) -> Result<Self, PlanError> {
        let Some(Value::Json(text) | Value::Text(text)) =
            page.rows.first().and_then(|row| row.values.first())
        else {
            return Err(PlanError::Missing);
        };

        match engine {
            Engine::Postgres => postgres(text),
            Engine::Cassandra => Err(PlanError::Missing),
        }
    }

    /// Depth-first, the order [`Plan::page`]'s rows and [`Plan::flat`] share.
    #[must_use]
    pub fn flat(&self) -> Vec<Flat<'_>> {
        let mut out = Vec::new();
        self.root.flatten(0, None, &mut out);
        out
    }

    #[must_use]
    pub const fn analyzed(&self) -> bool {
        self.root.actual.is_some()
    }

    /// What `node` spends beyond its children, of the whole plan, in percent:
    /// time once analyzed, cost before. A `Limit` costs less than its child,
    /// so it floors at zero.
    #[must_use]
    pub fn share(&self, node: &Node) -> u8 {
        let spent = |node: &Node| match node.actual {
            Some(actual) => actual.ms,
            None => node.total_cost,
        };
        let children: f64 = node.children.iter().map(spent).sum();
        let own = (spent(node) - children).max(0.0);
        let whole = spent(&self.root);
        if whole <= 0.0 {
            return 0;
        }
        let percent = (own / whole * 100.0).round().clamp(0.0, 100.0);

        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 0..=100 on the line above"
        )]
        let percent = percent as u8;
        percent
    }

    /// Depth-first, so a parent sits above its children as in `EXPLAIN`'s
    /// text.
    #[must_use]
    pub fn page(&self) -> Page {
        let mut rows = Vec::new();
        self.root.rows(&mut String::new(), None, &mut rows);
        let analyzed: &[&str] = if self.analyzed() {
            &ANALYZED_COLUMNS
        } else {
            &[]
        };

        Page {
            columns: COLUMNS
                .iter()
                .chain(analyzed)
                .map(|&column| column.to_owned())
                .collect(),
            rows,
            next: None,
            applied: None,
        }
    }
}

/// A node cell without the tree drawn before its label, for where it is read
/// on its own: the inspector, a copied cell. Labels never start with these.
#[must_use]
pub fn bare(value: &Value) -> Value {
    match value {
        Value::Text(text) => Value::Text(
            text.trim_start_matches(['│', '├', '└', '─', ' '])
                .to_owned(),
        ),
        other => other.clone(),
    }
}

/// A node with where it sits in the tree, by depth-first index.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flat<'a> {
    pub node: &'a Node,
    pub depth: usize,
    pub parent: Option<usize>,
}

impl Node {
    #[must_use]
    pub fn label(&self) -> String {
        match &self.detail {
            Some(detail) => format!("{} {detail}", self.operation),
            None => self.operation.clone(),
        }
    }

    fn flatten<'a>(&'a self, depth: usize, parent: Option<usize>, out: &mut Vec<Flat<'a>>) {
        let at = out.len();
        out.push(Flat {
            node: self,
            depth,
            parent,
        });
        for child in &self.children {
            child.flatten(depth + 1, Some(at), out);
        }
    }

    /// `last` is `None` at the root, which draws no branch.
    fn rows(&self, prefix: &mut String, last: Option<bool>, out: &mut Vec<Row>) {
        let branch = match last {
            None => "",
            Some(true) => "└─ ",
            Some(false) => "├─ ",
        };
        let mut values = vec![
            Value::Text(format!("{prefix}{branch}{}", self.label())),
            Value::Numeric(format!("{:.2}", self.startup_cost)),
            Value::Numeric(format!("{:.2}", self.total_cost)),
            Value::Int(i64::try_from(self.rows).unwrap_or(i64::MAX)),
            Value::Int(i64::try_from(self.width).unwrap_or(i64::MAX)),
        ];
        if let Some(actual) = self.actual {
            values.extend([
                Value::Numeric(format!("{:.0}", actual.rows)),
                Value::Numeric(format!("{:.0}", actual.loops)),
                Value::Numeric(format!("{:.3}", actual.ms)),
            ]);
        }
        out.push(Row { values });

        let kept = prefix.len();
        match last {
            None => {}
            Some(true) => prefix.push_str("   "),
            Some(false) => prefix.push_str("│  "),
        }
        for (at, child) in self.children.iter().enumerate() {
            child.rows(prefix, Some(at + 1 == self.children.len()), out);
        }
        prefix.truncate(kept);
    }
}

#[derive(Deserialize)]
struct Explained {
    #[serde(rename = "Plan")]
    plan: PgNode,
}

#[derive(Deserialize)]
struct PgNode {
    #[serde(rename = "Node Type")]
    node_type: String,
    #[serde(rename = "Strategy")]
    strategy: Option<String>,
    #[serde(rename = "Join Type")]
    join_type: Option<String>,
    #[serde(rename = "Operation")]
    operation: Option<String>,
    #[serde(rename = "Parallel Aware", default)]
    parallel: bool,
    #[serde(rename = "Index Name")]
    index: Option<String>,
    #[serde(rename = "Relation Name")]
    relation: Option<String>,
    #[serde(rename = "CTE Name")]
    cte: Option<String>,
    #[serde(rename = "Function Name")]
    function: Option<String>,
    #[serde(rename = "Alias")]
    alias: Option<String>,
    #[serde(rename = "Startup Cost")]
    startup_cost: f64,
    #[serde(rename = "Total Cost")]
    total_cost: f64,
    #[serde(rename = "Plan Rows")]
    rows: u64,
    #[serde(rename = "Plan Width")]
    width: u64,
    #[serde(rename = "Actual Rows")]
    actual_rows: Option<f64>,
    #[serde(rename = "Actual Loops")]
    actual_loops: Option<f64>,
    #[serde(rename = "Actual Total Time")]
    actual_ms: Option<f64>,
    #[serde(rename = "Plans", default)]
    children: Vec<Self>,
}

fn postgres(text: &str) -> Result<Plan, PlanError> {
    let explained: Vec<Explained> =
        serde_json::from_str(text).map_err(|error| PlanError::Unreadable(error.to_string()))?;
    let root = explained.into_iter().next().ok_or(PlanError::Missing)?;

    Ok(Plan {
        root: root.plan.into_node(),
    })
}

impl PgNode {
    fn into_node(self) -> Node {
        let (operation, detail) = self.label();
        Node {
            operation,
            detail,
            startup_cost: self.startup_cost,
            total_cost: self.total_cost,
            rows: self.rows,
            width: self.width,
            // A node that never ran reports zero loops and no time.
            actual: self.actual_loops.map(|loops| Actual {
                rows: self.actual_rows.unwrap_or(0.0) * loops,
                loops,
                ms: self.actual_ms.unwrap_or(0.0) * loops,
            }),
            children: self.children.into_iter().map(Self::into_node).collect(),
        }
    }

    /// Postgres's `ExplainNode`, for the keys the default format prints.
    fn label(&self) -> (String, Option<String>) {
        let name = match (self.node_type.as_str(), self.strategy.as_deref()) {
            ("Aggregate", Some("Sorted")) => "GroupAggregate".to_owned(),
            ("Aggregate", Some("Hashed")) => "HashAggregate".to_owned(),
            ("Aggregate", Some("Mixed")) => "MixedAggregate".to_owned(),
            ("ModifyTable", _) => self
                .operation
                .clone()
                .unwrap_or_else(|| self.node_type.clone()),
            (node_type, _) => match self.join_type.as_deref() {
                // The text format names the join type inside the node's name.
                Some(join) if join != "Inner" && node_type.ends_with(" Join") => {
                    format!("{} {join} Join", node_type.trim_end_matches(" Join"))
                }
                _ => node_type.to_owned(),
            },
        };

        let operation = if self.parallel {
            format!("Parallel {name}")
        } else {
            name
        };
        let using = self.index.as_ref().map(|index| format!("using {index}"));

        let target = self
            .relation
            .as_ref()
            .or(self.cte.as_ref())
            .or(self.function.as_ref());
        let on = match (target, &self.alias) {
            (Some(target), Some(alias)) if alias != target => Some(format!("on {target} {alias}")),
            (Some(target), _) => Some(format!("on {target}")),
            // A subquery scan names only its alias.
            (None, Some(alias)) => Some(format!("on {alias}")),
            (None, None) => None,
        };

        let detail = match (using, on) {
            (Some(using), Some(on)) => Some(format!("{using} {on}")),
            (using, on) => using.or(on),
        };
        (operation, detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOIN: &str = r#"[
      {
        "Plan": {
          "Node Type": "Hash Join",
          "Parallel Aware": false,
          "Join Type": "Left",
          "Startup Cost": 13.15,
          "Total Cost": 36.49,
          "Plan Rows": 510,
          "Plan Width": 72,
          "Plans": [
            {
              "Node Type": "Seq Scan",
              "Parent Relationship": "Outer",
              "Parallel Aware": false,
              "Relation Name": "orders",
              "Alias": "o",
              "Startup Cost": 0.00,
              "Total Cost": 20.20,
              "Plan Rows": 1020,
              "Plan Width": 40
            },
            {
              "Node Type": "Hash",
              "Parent Relationship": "Inner",
              "Parallel Aware": false,
              "Startup Cost": 11.40,
              "Total Cost": 11.40,
              "Plan Rows": 140,
              "Plan Width": 36,
              "Plans": [
                {
                  "Node Type": "Index Scan",
                  "Parallel Aware": false,
                  "Index Name": "customers_pkey",
                  "Relation Name": "customers",
                  "Alias": "customers",
                  "Startup Cost": 0.15,
                  "Total Cost": 11.40,
                  "Plan Rows": 140,
                  "Plan Width": 36
                }
              ]
            }
          ]
        }
      }
    ]"#;

    fn answer(json: &str) -> Page {
        Page {
            columns: vec!["QUERY PLAN".to_owned()],
            rows: vec![Row {
                values: vec![Value::Json(json.to_owned())],
            }],
            next: None,
            applied: None,
        }
    }

    fn labels(plan: &Plan) -> Vec<String> {
        plan.page()
            .rows
            .into_iter()
            .map(|row| match &row.values[0] {
                Value::Text(text) => text.clone(),
                other => panic!("a node is text, not {other:?}"),
            })
            .collect()
    }

    #[test]
    fn postgres_is_asked_for_json_and_cassandra_for_nothing() {
        let stmt = explaining(
            Engine::Postgres,
            "SELECT * FROM shop.orders",
            Analysis::Estimated,
        )
        .expect("Postgres plans");
        assert_eq!(stmt.sql, "EXPLAIN (FORMAT JSON) SELECT * FROM shop.orders");
        assert!(!stmt.mutates());

        assert_eq!(
            explaining(
                Engine::Cassandra,
                "SELECT * FROM shop.orders",
                Analysis::Estimated
            ),
            None
        );
    }

    #[test]
    fn an_analysis_runs_the_statement_and_a_write_is_classed_as_one() {
        let read =
            explaining(Engine::Postgres, "SELECT 1", Analysis::Analyzed).expect("Postgres plans");
        assert_eq!(read.sql, "EXPLAIN (ANALYZE, FORMAT JSON) SELECT 1");
        assert!(!read.mutates());

        let write = explaining(
            Engine::Postgres,
            "DELETE FROM shop.orders",
            Analysis::Analyzed,
        )
        .expect("Postgres plans");
        assert!(write.mutates(), "the posture gate must see the write");
    }

    #[test]
    fn a_statement_that_already_explains_is_recognised_in_any_case() {
        assert!(is_explain("  explain analyze SELECT 1"));
        assert!(is_explain("EXPLAIN SELECT 1"));
        assert!(!is_explain("SELECT 'EXPLAIN'"));
        assert!(!is_explain(""));
    }

    #[test]
    fn nodes_draw_as_a_tree_named_as_the_text_format_names_them() {
        let plan = Plan::from_page(Engine::Postgres, &answer(JOIN)).expect("a plan");

        assert_eq!(
            labels(&plan),
            [
                "Hash Left Join",
                "├─ Seq Scan on orders o",
                "└─ Hash",
                "   └─ Index Scan using customers_pkey on customers",
            ]
        );
    }

    #[test]
    fn each_row_carries_the_estimates() {
        let page = Plan::from_page(Engine::Postgres, &answer(JOIN))
            .expect("a plan")
            .page();

        assert_eq!(page.columns, COLUMNS);
        assert_eq!(
            page.rows[1].values[1..],
            [
                Value::Numeric("0.00".to_owned()),
                Value::Numeric("20.20".to_owned()),
                Value::Int(1020),
                Value::Int(40),
            ]
        );
    }

    #[test]
    fn a_continued_branch_keeps_its_rail() {
        let leaf = |name: &str| Node {
            operation: name.to_owned(),
            detail: None,
            startup_cost: 0.0,
            total_cost: 0.0,
            rows: 0,
            width: 0,
            actual: None,
            children: Vec::new(),
        };
        let plan = Plan {
            root: Node {
                children: vec![
                    Node {
                        children: vec![leaf("c")],
                        ..leaf("b")
                    },
                    leaf("d"),
                ],
                ..leaf("a")
            },
        };

        assert_eq!(labels(&plan), ["a", "├─ b", "│  └─ c", "└─ d"]);
    }

    #[test]
    fn aggregates_and_writes_take_their_strategy_and_operation() {
        let json = r#"[{"Plan": {
            "Node Type": "ModifyTable", "Operation": "Insert",
            "Relation Name": "orders", "Alias": "orders",
            "Startup Cost": 0, "Total Cost": 0.01, "Plan Rows": 0, "Plan Width": 0,
            "Plans": [{
                "Node Type": "Aggregate", "Strategy": "Hashed", "Parallel Aware": true,
                "Startup Cost": 1, "Total Cost": 2, "Plan Rows": 3, "Plan Width": 4
            }]
        }}]"#;
        let plan = Plan::from_page(Engine::Postgres, &answer(json)).expect("a plan");

        assert_eq!(
            labels(&plan),
            ["Insert on orders", "└─ Parallel HashAggregate"]
        );
    }

    #[test]
    fn an_answer_that_is_not_a_plan_says_so() {
        assert_eq!(
            Plan::from_page(Engine::Postgres, &Page::default()),
            Err(PlanError::Missing)
        );
        assert!(matches!(
            Plan::from_page(Engine::Postgres, &answer("not json")),
            Err(PlanError::Unreadable(_))
        ));
        assert_eq!(
            Plan::from_page(Engine::Postgres, &answer("[]")),
            Err(PlanError::Missing)
        );
    }
}

#[cfg(test)]
mod analyzed {
    use super::*;

    const ANALYZED: &str = r#"[{"Plan": {
        "Node Type": "Nested Loop", "Join Type": "Inner",
        "Startup Cost": 0, "Total Cost": 50, "Plan Rows": 10, "Plan Width": 8,
        "Actual Startup Time": 0.01, "Actual Total Time": 4.0,
        "Actual Rows": 12, "Actual Loops": 1,
        "Plans": [
            {"Node Type": "Seq Scan", "Relation Name": "orders", "Alias": "orders",
             "Startup Cost": 0, "Total Cost": 10, "Plan Rows": 3, "Plan Width": 8,
             "Actual Total Time": 0.5, "Actual Rows": 3, "Actual Loops": 1},
            {"Node Type": "Index Scan", "Index Name": "line_pkey",
             "Relation Name": "line", "Alias": "line",
             "Startup Cost": 0, "Total Cost": 40, "Plan Rows": 4, "Plan Width": 8,
             "Actual Total Time": 1.0, "Actual Rows": 4, "Actual Loops": 3}
        ]
    }, "Planning Time": 0.1, "Execution Time": 4.2}]"#;

    fn plan() -> Plan {
        Plan::from_page(
            Engine::Postgres,
            &Page {
                columns: vec!["QUERY PLAN".to_owned()],
                rows: vec![Row {
                    values: vec![Value::Json(ANALYZED.to_owned())],
                }],
                next: None,
                applied: None,
            },
        )
        .expect("a plan")
    }

    #[test]
    fn actual_rows_and_time_are_counted_over_every_loop() {
        let plan = plan();

        assert_eq!(
            plan.root.children[1].actual,
            Some(Actual {
                rows: 12.0,
                loops: 3.0,
                ms: 3.0
            })
        );
        assert!(plan.analyzed());
    }

    #[test]
    fn an_analyzed_share_is_of_time_not_cost() {
        let plan = plan();

        assert_eq!(plan.share(&plan.root.children[1]), 75);
        assert_eq!(plan.share(&plan.root.children[0]), 13);
        assert_eq!(plan.share(&plan.root), 13);
    }

    #[test]
    fn an_analyzed_tree_adds_its_actual_columns() {
        let page = plan().page();

        assert_eq!(page.columns.len(), COLUMNS.len() + ANALYZED_COLUMNS.len());
        assert_eq!(
            page.rows[2].values[5..],
            [
                Value::Numeric("12".to_owned()),
                Value::Numeric("3".to_owned()),
                Value::Numeric("3.000".to_owned()),
            ]
        );
    }
}
