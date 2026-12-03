//! Searching a panel: the term, where it applies, and the prompt that collects
//! it.

use std::ops::Range;

use crate::fuzzy::{Fuzzy, Hit};
use crate::panel::Panel;

/// Non-empty, so `Option<Search>` means "no search" and an empty query clears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    term: String,
    matcher: Matcher,
}

/// Fuzzy suits short names; over long text a subsequence matches nearly every
/// line, so free text stays literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matching {
    Literal,
    Fuzzy,
}

impl Matching {
    #[must_use]
    pub fn search(self, raw: &str) -> Option<Search> {
        match self {
            Self::Literal => Search::literal(raw),
            Self::Fuzzy => Search::fuzzy(raw),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Matcher {
    /// The term case-folded.
    Literal(String),
    Fuzzy(Fuzzy),
}

impl Search {
    /// Case-insensitive substring, no metacharacters: a half-typed query is
    /// never an error.
    #[must_use]
    pub fn literal(raw: &str) -> Option<Self> {
        if raw.is_empty() {
            return None;
        }

        Some(Self {
            term: raw.to_owned(),
            matcher: Matcher::Literal(raw.chars().flat_map(char::to_lowercase).collect()),
        })
    }

    /// [`Fuzzy`]'s terms: `None` for a blank query.
    #[must_use]
    pub fn fuzzy(raw: &str) -> Option<Self> {
        Some(Self {
            term: raw.to_owned(),
            matcher: Matcher::Fuzzy(Fuzzy::new(raw)?),
        })
    }

    #[must_use]
    pub fn matches(&self, haystack: &str) -> bool {
        self.find(haystack).is_some()
    }

    /// Byte ranges into `haystack`, sorted and disjoint.
    #[must_use]
    pub fn ranges(&self, haystack: &str) -> Vec<Range<usize>> {
        self.find(haystack)
            .map(|hit| hit.ranges)
            .unwrap_or_default()
    }

    /// Every literal hit scores zero.
    #[must_use]
    pub fn find(&self, haystack: &str) -> Option<Hit> {
        match &self.matcher {
            Matcher::Literal(folded) => {
                let ranges = occurrences(folded, haystack);
                (!ranges.is_empty()).then_some(Hit { score: 0, ranges })
            }
            Matcher::Fuzzy(fuzzy) => fuzzy.find(haystack),
        }
    }

    /// As typed.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.term
    }
}

/// `to_lowercase` is not length-preserving (`İ` folds to two chars), so hits
/// are mapped back through a per-byte table, snapping outward to whole
/// characters.
fn occurrences(term: &str, haystack: &str) -> Vec<Range<usize>> {
    let (folded, sources) = fold(haystack);
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut at = 0;

    while let Some(hit) = folded[at..].find(term) {
        let start = at + hit;
        let end = start + term.len();
        let range = sources[start].start..sources[end - 1].end;
        at = end;

        // A hit can snap outward into a character an earlier hit claimed.
        // Source ranges are monotonic, so checking the last one suffices.
        match ranges.last() {
            Some(last) if last.end > range.start => {}
            _ => ranges.push(range),
        }
    }

    ranges
}

/// One entry per folded byte: the source character's range.
fn fold(haystack: &str) -> (String, Vec<Range<usize>>) {
    let mut folded = String::with_capacity(haystack.len());
    let mut sources = Vec::with_capacity(haystack.len());

    for (offset, character) in haystack.char_indices() {
        let source = offset..offset + character.len_utf8();
        let before = folded.len();

        folded.extend(character.to_lowercase());
        sources.resize(folded.len(), source);
        debug_assert!(folded.len() > before, "a fold produces at least one byte");
    }

    (folded, sources)
}

/// `Queries` means its Logs tab; the SQL tab takes `/` as text. Keyed off this
/// rather than [`Panel`] so every accessor is total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Searched {
    Tables,
    Ddl,
    Contents,
    Queries,
}

impl Searched {
    #[must_use]
    pub const fn of(panel: Panel) -> Option<Self> {
        match panel {
            Panel::Objects => Some(Self::Tables),
            Panel::Structure => Some(Self::Ddl),
            Panel::Contents => Some(Self::Contents),
            Panel::Queries => Some(Self::Queries),
        }
    }

    #[must_use]
    pub const fn panel(self) -> Panel {
        match self {
            Self::Tables => Panel::Objects,
            Self::Ddl => Panel::Structure,
            Self::Contents => Panel::Contents,
            Self::Queries => Panel::Queries,
        }
    }

    /// The tree lists names; the rest is free text.
    #[must_use]
    pub const fn matching(self) -> Matching {
        match self {
            Self::Tables => Matching::Fuzzy,
            Self::Ddl | Self::Contents | Self::Queries => Matching::Literal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Forwards,
    Backwards,
}

impl Direction {
    /// A zero `len` returns zero rather than panicking.
    #[must_use]
    pub const fn step(self, at: usize, len: usize) -> usize {
        if len == 0 {
            return 0;
        }

        match self {
            Self::Forwards => (at + 1) % len,
            Self::Backwards => (at + len - 1) % len,
        }
    }
}

/// One type for every panel: `column` is zero in a list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Origin {
    pub row: usize,
    pub column: usize,
}

/// Lives in [`crate::overlay::Overlay`], so a palette and a prompt at once is
/// unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    target: Searched,
    query: String,
    /// Live search overwrites the target's search per keystroke, so `esc` needs
    /// this.
    previous: Option<Search>,
    /// Every keystroke searches from here, so extending a term does not walk
    /// the cursor.
    origin: Origin,
}

impl Prompt {
    #[must_use]
    pub fn opened(target: Searched, previous: Option<Search>, origin: Origin) -> Self {
        Self {
            target,
            query: String::new(),
            previous,
            origin,
        }
    }

    /// `tab` is inert under a prompt, so the target cannot change.
    #[must_use]
    pub const fn target(&self) -> Searched {
        self.target
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[must_use]
    pub const fn previous(&self) -> Option<&Search> {
        self.previous.as_ref()
    }

    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }

    #[must_use]
    pub fn search(&self) -> Option<Search> {
        self.target.matching().search(&self.query)
    }

    pub fn push(&mut self, character: char) {
        self.query.push(character);
    }

    pub fn pop(&mut self) {
        self.query.pop();
    }
}

/// Not a [`Prompt`]: an overlay search overwrites nothing, and nothing survives
/// it closing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sift {
    query: String,
    /// Every keystroke searches from here.
    origin: usize,
    matching: Matching,
}

impl Sift {
    #[must_use]
    pub const fn opened(origin: usize, matching: Matching) -> Self {
        Self {
            query: String::new(),
            origin,
            matching,
        }
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[must_use]
    pub const fn origin(&self) -> usize {
        self.origin
    }

    #[must_use]
    pub fn search(&self) -> Option<Search> {
        self.matching.search(&self.query)
    }

    pub fn push(&mut self, character: char) {
        self.query.push(character);
    }

    /// `false` on an empty query, which closes the prompt.
    pub fn pop(&mut self) -> bool {
        self.query.pop().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_query_is_not_a_search() {
        assert_eq!(
            Search::literal(""),
            None,
            "an empty search is what None means"
        );
    }

    #[test]
    fn matching_ignores_case_in_both_directions() {
        let search = Search::literal("ORD").expect("non-empty");

        assert!(search.matches("orders"));
        assert!(search.matches("ORDERS"));
        assert!(Search::literal("ord").expect("non-empty").matches("ORDERS"));
    }

    #[test]
    fn matching_is_a_substring_anywhere_and_not_a_prefix() {
        let search = Search::literal("by").expect("non-empty");

        assert!(search.matches("orders_by_customer"));
        assert!(!search.matches("orders"));
    }

    #[test]
    fn a_metacharacter_is_matched_literally() {
        assert!(Search::literal(".*").expect("non-empty").matches("a.*b"));
        assert!(
            !Search::literal(".*")
                .expect("non-empty")
                .matches("anything")
        );
    }

    #[test]
    fn folding_reaches_past_ascii() {
        // Cell values are arbitrary text, so full Unicode lowercasing.
        assert!(Search::literal("é").expect("non-empty").matches("CAFÉ"));
    }

    #[test]
    fn the_term_and_the_haystack_fold_the_same_way() {
        // Final sigma: the term is folded per char like the haystack, so `Σ`
        // mid-word still matches.
        assert!(Search::literal("ΟΣ").expect("non-empty").matches("ΟΔΟΣ"));
    }

    #[test]
    fn the_term_is_kept_as_typed_for_the_marker() {
        assert_eq!(Search::literal("ORD").expect("non-empty").as_str(), "ORD");
    }

    #[test]
    fn ranges_are_every_occurrence_in_order() {
        let search = Search::literal("or").expect("non-empty");

        assert_eq!(search.ranges("orders_by_order"), vec![0..2, 10..12]);
    }

    #[test]
    fn ranges_index_the_haystack_as_given() {
        let search = Search::literal("ord").expect("non-empty");
        let haystack = "ORDERS";

        let ranges = search.ranges(haystack);

        assert_eq!(ranges, vec![0..3]);
        assert_eq!(
            &haystack[ranges[0].clone()],
            "ORD",
            "a valid slice, as given"
        );
    }

    #[test]
    fn ranges_survive_a_fold_that_changes_length() {
        // `İ` folds to two chars.
        let search = Search::literal("i̇stanbul").expect("non-empty");
        let haystack = "in İstanbul";

        let ranges = search.ranges(haystack);

        assert_eq!(ranges.len(), 1);
        assert_eq!(&haystack[ranges[0].clone()], "İstanbul");
    }

    #[test]
    fn a_hit_inside_an_expansion_snaps_out_to_a_character() {
        // `i` hits half of `İ`'s expansion; the range must be the whole
        // character.
        let search = Search::literal("i").expect("non-empty");
        let haystack = "İstanbul";

        let ranges = search.ranges(haystack);

        assert_eq!(ranges, vec![0..2]);
        assert_eq!(&haystack[ranges[0].clone()], "İ");
    }

    #[test]
    fn a_dotless_i_is_not_an_i() {
        // U+0131 and `i` are different letters.
        let search = Search::literal("i").expect("non-empty");

        assert!(!search.matches("kırmızı"));
    }

    #[test]
    fn overlapping_occurrences_are_reported_once_each() {
        let search = Search::literal("aa").expect("non-empty");

        assert_eq!(search.ranges("aaaa"), vec![0..2, 2..4], "disjoint");
    }

    #[test]
    fn no_occurrence_is_no_ranges_and_no_match() {
        let search = Search::literal("zzz").expect("non-empty");

        assert!(search.ranges("orders").is_empty());
        assert!(!search.matches("orders"));
    }

    #[test]
    fn a_fuzzy_search_skips_between_letters() {
        let search = Search::fuzzy("vidchunk").expect("a term");

        assert!(search.matches("video_chunks"));
        assert!(search.matches("video_chunk_details"));
        assert!(!search.matches("videos"));
        assert!(
            !Search::literal("vidchunk")
                .expect("non-empty")
                .matches("video_chunks"),
            "literal stays a substring"
        );
    }

    #[test]
    fn fuzzy_ranges_are_the_matched_letters() {
        let haystack = "video_chunks";
        let ranges = Search::fuzzy("vidchunk").expect("a term").ranges(haystack);

        let matched: Vec<&str> = ranges.into_iter().map(|range| &haystack[range]).collect();

        assert_eq!(matched, ["vid", "chunk"]);
    }

    #[test]
    fn fuzzy_terms_match_in_any_order() {
        let search = Search::fuzzy("chunk video").expect("a term");

        assert!(search.matches("video_chunks"));
        assert!(!search.matches("videos"));
    }

    #[test]
    fn a_blank_fuzzy_query_is_not_a_search() {
        assert_eq!(Search::fuzzy("  "), None);
    }

    #[test]
    fn a_fuzzy_search_keeps_the_term_as_typed() {
        assert_eq!(
            Search::fuzzy("vid chunk").expect("a term").as_str(),
            "vid chunk"
        );
    }

    #[test]
    fn only_the_tree_searches_fuzzily() {
        assert_eq!(Searched::Tables.matching(), Matching::Fuzzy);
        assert_eq!(Searched::Ddl.matching(), Matching::Literal);
        assert_eq!(Searched::Contents.matching(), Matching::Literal);
        assert_eq!(Searched::Queries.matching(), Matching::Literal);
    }

    #[test]
    fn a_prompt_searches_as_its_target_does() {
        let mut tables = Prompt::opened(Searched::Tables, None, Origin::default());
        let mut ddl = Prompt::opened(Searched::Ddl, None, Origin::default());
        for character in "vidchunk".chars() {
            tables.push(character);
            ddl.push(character);
        }

        assert!(tables.search().expect("a term").matches("video_chunks"));
        assert!(!ddl.search().expect("a term").matches("video_chunks"));
    }

    #[test]
    fn a_sift_searches_as_it_was_opened() {
        let mut fuzzy = Sift::opened(0, Matching::Fuzzy);
        let mut literal = Sift::opened(0, Matching::Literal);
        for character in "tgl".chars() {
            fuzzy.push(character);
            literal.push(character);
        }

        assert!(fuzzy.search().expect("a term").matches("toggle"));
        assert!(!literal.search().expect("a term").matches("toggle"));
    }

    #[test]
    fn every_panel_can_hold_a_search() {
        assert_eq!(Searched::of(Panel::Objects), Some(Searched::Tables));
        assert_eq!(Searched::of(Panel::Structure), Some(Searched::Ddl));
        assert_eq!(Searched::of(Panel::Contents), Some(Searched::Contents));
        assert_eq!(Searched::of(Panel::Queries), Some(Searched::Queries));
    }

    #[test]
    fn a_step_wraps_at_both_ends() {
        assert_eq!(Direction::Forwards.step(2, 3), 0);
        assert_eq!(Direction::Backwards.step(0, 3), 2);
        assert_eq!(Direction::Forwards.step(0, 1), 0, "one row is its own next");
    }

    #[test]
    fn a_target_names_the_panel_it_came_from() {
        for panel in Panel::ALL {
            if let Some(target) = Searched::of(panel) {
                assert_eq!(target.panel(), panel);
            }
        }
    }

    #[test]
    fn a_sift_remembers_the_row_it_opened_on() {
        let sift = Sift::opened(7, Matching::Fuzzy);

        assert_eq!(sift.origin(), 7);
        assert_eq!(sift.query(), "");
        assert!(sift.search().is_none(), "an empty query matches nothing");
    }

    #[test]
    fn a_sift_builds_a_search_from_what_was_typed() {
        let mut sift = Sift::opened(0, Matching::Fuzzy);
        sift.push('A');
        sift.push('s');

        assert_eq!(sift.query(), "As");
        assert!(
            sift.search()
                .expect("two characters is a term")
                .matches("Ash dark"),
            "the term folds case, as every search does"
        );
    }

    #[test]
    fn popping_an_empty_sift_reports_that_it_is_spent() {
        let mut sift = Sift::opened(0, Matching::Fuzzy);
        sift.push('a');

        assert!(sift.pop(), "a sift with characters left is not spent");
        assert!(!sift.pop(), "popping nothing is what closes the prompt");
        assert_eq!(sift.query(), "");
    }
}
