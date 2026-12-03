//! Splitting a drawn string at its matches. Computed against the drawn string:
//! DDL wraps and truncates here, so source offsets would be wrong. A match
//! split by a wrap is painted on neither half.

use std::ops::Range;

use ld_domain::search::Search;
use ld_domain::style::Token;
use ratatui::style::Style;
use ratatui::text::Span as TextSpan;

use crate::theme::Theme;

/// `Match` is foreground-only, so it composes with the segment's style.
pub(crate) fn spans(
    text: &str,
    search: Option<&Search>,
    base: Style,
    theme: Theme,
) -> Vec<TextSpan<'static>> {
    let ranges = search.map(|search| search.ranges(text)).unwrap_or_default();

    ranged(text, &ranges, base, theme)
}

/// `ranges` sorted, disjoint and on character boundaries; any part past the
/// end of `text` is dropped, so a cut string keeps its leading hits.
pub(crate) fn ranged(
    text: &str,
    ranges: &[Range<usize>],
    base: Style,
    theme: Theme,
) -> Vec<TextSpan<'static>> {
    let matched = base.patch(theme.style(Token::Match));
    let mut spans = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut at = 0;

    for range in ranges {
        let end = range.end.min(text.len());
        if range.start >= end || !text.is_char_boundary(end) {
            continue;
        }
        if at < range.start {
            spans.push(TextSpan::styled(text[at..range.start].to_owned(), base));
        }
        spans.push(TextSpan::styled(text[range.start..end].to_owned(), matched));
        at = end;
    }

    if at < text.len() || spans.is_empty() {
        spans.push(TextSpan::styled(text[at..].to_owned(), base));
    }

    spans
}

#[cfg(test)]
mod tests {
    use ratatui::style::Modifier;

    use super::*;

    #[test]
    fn an_unmatched_string_is_one_span() {
        let spans = spans("orders", None, Style::default(), Theme::default());

        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].content, "orders");
    }

    #[test]
    fn a_match_is_split_out_and_keeps_the_base_style() {
        let search = Search::literal("der").expect("non-empty");
        let base = Style::default().add_modifier(Modifier::DIM);
        let theme = Theme::default();

        let spans = spans("orders", Some(&search), base, theme);

        let texts: Vec<&str> = spans.iter().map(|span| span.content.as_ref()).collect();
        assert_eq!(texts, vec!["or", "der", "s"]);
        assert!(
            spans[1].style.fg == theme.style(Token::Match).fg,
            "the match wears Token::Match"
        );
        assert!(
            spans[1].style.add_modifier.contains(Modifier::DIM),
            "and keeps what the base already carried"
        );
    }

    #[test]
    fn a_range_past_a_cut_string_is_clipped_to_it() {
        let spans = ranged("ord…", &[0..2, 3..9], Style::default(), Theme::default());

        let texts: Vec<&str> = spans.iter().map(|span| span.content.as_ref()).collect();
        assert_eq!(texts, ["or", "d", "…"]);
    }

    #[test]
    fn a_match_at_both_ends_leaves_no_empty_span() {
        let search = Search::literal("o").expect("non-empty");

        let spans = spans("oro", Some(&search), Style::default(), Theme::default());

        assert!(spans.iter().all(|span| !span.content.is_empty()));
    }
}
