use crate::model::{Schema, SchemaKind};
use crate::style::{Segment, Token};

/// Owned: a result outlives the schema reload that dropped its table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRef {
    pub namespace: String,
    pub table: String,
    /// Carried: a result outlives the catalog that said so.
    pub kind: SchemaKind,
}

impl TableRef {
    #[must_use]
    pub fn new(namespace: &str, table: &str) -> Self {
        Self {
            namespace: namespace.to_owned(),
            table: table.to_owned(),
            kind: SchemaKind::User,
        }
    }

    #[must_use]
    pub fn in_schema(schema: &Schema, table: &str) -> Self {
        Self {
            kind: schema.kind(),
            ..Self::new(&schema.name, table)
        }
    }

    #[must_use]
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.namespace, self.table)
    }

    /// A system namespace is faint on both halves, as in the tree.
    #[must_use]
    pub fn segments(&self) -> Vec<Segment> {
        let (namespace, table) = match self.kind {
            SchemaKind::System => (Token::Faint, Token::Faint),
            SchemaKind::User => (Token::Schema, Token::Table),
        };

        vec![
            Segment::styled(self.namespace.clone(), namespace),
            Segment::styled(".", Token::Faint),
            Segment::styled(self.table.clone(), table),
        ]
    }
}

/// Whose DDL Results shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Defined {
    Schema { name: String, kind: SchemaKind },
    Relation(TableRef),
}

impl Defined {
    #[must_use]
    pub fn segments(&self) -> Vec<Segment> {
        match self {
            Self::Schema { name, kind } => vec![Segment::styled(
                name.clone(),
                match kind {
                    SchemaKind::System => Token::Faint,
                    SchemaKind::User => Token::Schema,
                },
            )],
            Self::Relation(table) => table.segments(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    Table(TableRef),
    Typed(String),
    /// The statement whose plan this is, as typed.
    Plan(String, crate::plan::Analysis),
}

impl Subject {
    /// Whitespace runs collapse, so a multi-line buffer titles in one line.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Table(table) => table.qualified(),
            Self::Typed(sql) | Self::Plan(sql, _) => {
                sql.split_whitespace().collect::<Vec<_>>().join(" ")
            }
        }
    }

    /// `None` for a typed statement, whose columns belong to no one table.
    #[must_use]
    pub const fn table(&self) -> Option<&TableRef> {
        match self {
            Self::Table(table) => Some(table),
            Self::Typed(_) | Self::Plan(..) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_qualified_name_reads_the_way_cql_writes_it() {
        assert_eq!(TableRef::new("shop", "orders").qualified(), "shop.orders");
    }

    #[test]
    fn a_table_subject_is_labelled_by_its_qualified_name() {
        assert_eq!(
            Subject::Table(TableRef::new("shop", "orders")).label(),
            "shop.orders"
        );
    }

    #[test]
    fn a_typed_subject_collapses_to_one_line() {
        assert_eq!(
            Subject::Typed("SELECT *\n  FROM shop.orders\nLIMIT 10".to_owned()).label(),
            "SELECT * FROM shop.orders LIMIT 10"
        );
    }

    #[test]
    fn only_a_table_subject_names_a_table() {
        assert_eq!(
            Subject::Table(TableRef::new("shop", "orders")).table(),
            Some(&TableRef::new("shop", "orders"))
        );
        assert_eq!(Subject::Typed("SELECT 1".to_owned()).table(), None);
    }
}
