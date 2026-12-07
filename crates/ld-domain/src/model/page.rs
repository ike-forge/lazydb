//! One page of a result set, carrying the cursor for the next: nothing assumes
//! the whole result fits in memory.

use crate::model::value::Value;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub columns: Vec<String>,
    pub rows: Vec<Row>,
    /// `None` when the cluster reported no further pages.
    pub next: Option<PagingState>,
    /// `Some` when the statement returned no result set: a write or DDL.
    pub applied: Option<Applied>,
}

/// What a statement without a result set reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// Postgres' command tag.
    Counted(u64),
    /// CQL answers a write with `Void`: writes are blind, so nothing was
    /// counted, and a missing key deletes as well as a present one.
    Uncounted,
}

impl Applied {
    #[must_use]
    pub fn describe(self) -> String {
        match self {
            Self::Counted(1) => "1 row affected".to_owned(),
            Self::Counted(count) => format!("{count} rows affected"),
            Self::Uncounted => "applied".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub values: Vec<Value>,
}

/// Opaque: never interpreted, only handed back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagingState(pub Vec<u8>);

impl Page {
    #[must_use]
    pub const fn has_more(&self) -> bool {
        self.next.is_some()
    }
}
