//! Literal full-text queries, ranking and paging.
//!
//! This crate never touches a database. It turns untrusted text into an FTS5
//! expression made only of quoted phrases, and orders the candidates a store
//! returns. Nothing here can select a project or a file.
#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::fmt;

/// Longest accepted query, in bytes.
pub const MAX_QUERY_BYTES: usize = 512;
/// Most distinct terms in one query.
pub const MAX_TERMS: usize = 16;
/// Longest accepted term, in bytes.
pub const MAX_TERM_BYTES: usize = 128;
/// Largest page a caller may request.
pub const MAX_PAGE_LIMIT: u32 = 100;
/// Page size used when the caller does not choose one.
pub const DEFAULT_PAGE_LIMIT: u32 = 20;
/// Candidates ranked per search. Search pages never reach past this window.
pub const MAX_CANDIDATES: u32 = 500;
/// Furthest offset accepted when listing.
pub const MAX_LIST_OFFSET: u32 = 100_000;

/// Age at which the recency boost has fallen to half.
const RECENCY_HALF_SECONDS: f64 = 30.0 * 24.0 * 60.0 * 60.0;
const RECENCY_WEIGHT: f64 = 0.25;
const IMPORTANCE_WEIGHT: f64 = 0.25;

/// Why a query or page was refused. Carries no caller text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchError {
    /// No term contains a letter or digit.
    Empty,
    /// The query exceeds [`MAX_QUERY_BYTES`].
    TooLong,
    /// The query has more than [`MAX_TERMS`] distinct terms.
    TooManyTerms,
    /// A term exceeds [`MAX_TERM_BYTES`].
    TermTooLong,
    /// The query contains a control character that is not whitespace.
    ControlCharacter,
    /// The page size is zero or above [`MAX_PAGE_LIMIT`].
    PageLimit,
    /// The page starts past the reachable window.
    PageOffset,
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "query has no searchable terms",
            Self::TooLong => "query is too long",
            Self::TooManyTerms => "query has too many terms",
            Self::TermTooLong => "query term is too long",
            Self::ControlCharacter => "query contains a control character",
            Self::PageLimit => "page limit is out of range",
            Self::PageOffset => "page offset is out of range",
        })
    }
}

impl std::error::Error for SearchError {}

/// A query whose every term is matched literally. All terms must be present.
#[derive(Clone, PartialEq, Eq)]
pub struct LiteralQuery {
    normalized: String,
    expression: String,
}

/// Lowercases a title and collapses its whitespace. Titles that agree after
/// this are the same title to [`LiteralQuery::is_exact`].
pub fn normalize_title(title: &str) -> String {
    let words: Vec<_> = title.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

impl LiteralQuery {
    /// Splits on whitespace and quotes each term, so FTS5 operators, column
    /// filters, prefix markers and quotes lose their meaning.
    pub fn parse(input: &str) -> Result<Self, SearchError> {
        if input.len() > MAX_QUERY_BYTES {
            return Err(SearchError::TooLong);
        }
        if input.chars().any(|c| c.is_control() && !c.is_whitespace()) {
            return Err(SearchError::ControlCharacter);
        }
        let mut terms: Vec<&str> = Vec::new();
        for term in input.split_whitespace() {
            // Pure punctuation yields no FTS5 token and cannot match.
            if !term.chars().any(char::is_alphanumeric) || terms.contains(&term) {
                continue;
            }
            if term.len() > MAX_TERM_BYTES {
                return Err(SearchError::TermTooLong);
            }
            if terms.len() == MAX_TERMS {
                return Err(SearchError::TooManyTerms);
            }
            terms.push(term);
        }
        if terms.is_empty() {
            return Err(SearchError::Empty);
        }
        let expression = terms
            .iter()
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Self {
            normalized: normalize_title(input),
            expression,
        })
    }

    /// The FTS5 expression. Bind it as a parameter to MATCH.
    pub fn fts_expression(&self) -> &str {
        &self.expression
    }

    /// The whole query in the form [`normalize_title`] gives titles.
    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    /// Whether a title is the query itself, ignoring case and spacing.
    pub fn is_exact(&self, title: &str) -> bool {
        normalize_title(title) == self.normalized
    }
}

impl fmt::Debug for LiteralQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LiteralQuery(..)")
    }
}

/// A bounded slice of an ordered result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    limit: u32,
    offset: u32,
}

impl Page {
    /// Checks the size and offset against the fixed bounds.
    pub fn new(limit: u32, offset: u32) -> Result<Self, SearchError> {
        if limit == 0 || limit > MAX_PAGE_LIMIT {
            return Err(SearchError::PageLimit);
        }
        if offset > MAX_LIST_OFFSET {
            return Err(SearchError::PageOffset);
        }
        Ok(Self { limit, offset })
    }

    /// Most results to return.
    pub fn limit(self) -> u32 {
        self.limit
    }

    /// Results to skip.
    pub fn offset(self) -> u32 {
        self.offset
    }

    /// Shortens a page that would reach past the ranked candidate window.
    /// Rejects one that starts past it.
    pub fn within_candidates(self) -> Result<Self, SearchError> {
        if self.offset >= MAX_CANDIDATES {
            return Err(SearchError::PageOffset);
        }
        Ok(Self {
            limit: self.limit.min(MAX_CANDIDATES - self.offset),
            ..self
        })
    }
}

impl Default for Page {
    fn default() -> Self {
        Self {
            limit: DEFAULT_PAGE_LIMIT,
            offset: 0,
        }
    }
}

/// Inputs to the ranking policy for one candidate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RankSignals<'a> {
    /// FTS5 `bm25()`. Lower is better and matches are negative.
    pub bm25: f64,
    /// Whether the title equals the query.
    pub exact: bool,
    /// Last edit, in Unix seconds.
    pub updated_at: i64,
    /// Importance scaled to `0.0..=1.0`.
    pub importance: f64,
    /// Final tie-break. Must be unique per record.
    pub id: &'a str,
}

/// Relevance boosted by at most a quarter each for recency and importance.
/// Higher is better. The boost is multiplicative because BM25 has no fixed
/// scale.
pub fn score(signals: &RankSignals<'_>, now: i64) -> f64 {
    let relevance = if signals.bm25.is_finite() {
        (-signals.bm25).max(0.0)
    } else {
        0.0
    };
    let age = now.saturating_sub(signals.updated_at).max(0) as f64;
    let recency = RECENCY_HALF_SECONDS / (RECENCY_HALF_SECONDS + age);
    let importance = if signals.importance.is_finite() {
        signals.importance.clamp(0.0, 1.0)
    } else {
        0.0
    };
    relevance * (1.0 + RECENCY_WEIGHT * recency + IMPORTANCE_WEIGHT * importance)
}

/// Best match first: exact titles, then score, then newest, then ID.
pub fn compare(a: &RankSignals<'_>, b: &RankSignals<'_>, now: i64) -> Ordering {
    b.exact
        .cmp(&a.exact)
        .then_with(|| score(b, now).total_cmp(&score(a, now)))
        .then_with(|| b.updated_at.cmp(&a.updated_at))
        .then_with(|| a.id.cmp(b.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    const YEAR: i64 = 365 * 24 * 60 * 60;

    fn signals(id: &str) -> RankSignals<'_> {
        RankSignals {
            bm25: -1.0,
            exact: false,
            updated_at: 0,
            importance: 0.5,
            id,
        }
    }

    #[test]
    fn operators_and_quotes_are_literal() {
        let query = LiteralQuery::parse("title:foo OR \"bar* NEAR(a, b) -x ^y").unwrap();
        assert_eq!(
            query.fts_expression(),
            "\"title:foo\" \"OR\" \"\"\"bar*\" \"NEAR(a,\" \"b)\" \"-x\" \"^y\""
        );
    }

    #[test]
    fn bounds_and_empty_queries_are_rejected() {
        let parse = |s: &str| LiteralQuery::parse(s).unwrap_err();
        assert_eq!(parse("  \t "), SearchError::Empty);
        assert_eq!(parse("*** \"\" --"), SearchError::Empty);
        assert_eq!(parse("a\0b"), SearchError::ControlCharacter);
        assert_eq!(
            parse(&"a".repeat(MAX_QUERY_BYTES + 1)),
            SearchError::TooLong
        );
        assert_eq!(
            parse(&"a".repeat(MAX_TERM_BYTES + 1)),
            SearchError::TermTooLong
        );
        let many = (0..=MAX_TERMS)
            .map(|n| format!("t{n} "))
            .collect::<String>();
        assert_eq!(parse(&many), SearchError::TooManyTerms);
        // Repeats do not count against the limit.
        assert!(LiteralQuery::parse(&"same ".repeat(MAX_TERMS + 5)).is_ok());
    }

    #[test]
    fn debug_output_hides_the_query() {
        let query = LiteralQuery::parse("private words").unwrap();
        assert!(!format!("{query:?}").contains("private"));
    }

    #[test]
    fn exact_ignores_case_and_spacing() {
        let query = LiteralQuery::parse("  Größe  MATTERS ").unwrap();
        assert!(query.is_exact("größe matters"));
        assert!(!query.is_exact("größe matters more"));
        assert_eq!(query.normalized(), normalize_title("GRÖẞE\u{a0}\tMatters"));
    }

    #[test]
    fn page_limits() {
        assert_eq!(Page::new(0, 0), Err(SearchError::PageLimit));
        assert_eq!(
            Page::new(MAX_PAGE_LIMIT + 1, 0),
            Err(SearchError::PageLimit)
        );
        assert_eq!(
            Page::new(1, MAX_LIST_OFFSET + 1),
            Err(SearchError::PageOffset)
        );
    }

    #[test]
    fn the_last_candidate_page_is_shortened() {
        let within = |limit, offset| Page::new(limit, offset).unwrap().within_candidates();
        assert_eq!(within(100, 400), Page::new(100, 400));
        assert_eq!(within(30, 480), Page::new(20, 480));
        assert_eq!(within(100, MAX_CANDIDATES - 1), Page::new(1, 499));
        assert_eq!(within(1, MAX_CANDIDATES), Err(SearchError::PageOffset));
    }

    #[test]
    fn ranking_prefers_exact_then_relevance_recency_importance_and_id() {
        let now = YEAR;
        let base = signals("b");
        let exact = RankSignals {
            exact: true,
            bm25: -0.1,
            ..base
        };
        let relevant = RankSignals { bm25: -3.0, ..base };
        let recent = RankSignals {
            updated_at: now,
            ..base
        };
        let important = RankSignals {
            importance: 1.0,
            ..base
        };
        let tied = signals("a");
        for better in [exact, relevant, recent, important, tied] {
            assert_eq!(compare(&better, &base, now), Ordering::Less);
            assert_eq!(compare(&base, &better, now), Ordering::Greater);
        }
        assert_eq!(compare(&exact, &relevant, now), Ordering::Less);
    }

    #[test]
    fn invalid_numbers_do_not_break_ordering() {
        let bad = RankSignals {
            bm25: f64::NAN,
            importance: f64::INFINITY,
            ..signals("a")
        };
        assert_eq!(score(&bad, 0), 0.0);
        assert_eq!(compare(&bad, &bad, 0), Ordering::Equal);
    }
}
