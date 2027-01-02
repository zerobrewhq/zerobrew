//! Formula search for `zb search`, matching names and aliases the way
//! `brew search` does.

use std::cmp::Ordering;
use std::collections::HashSet;

use regex::Regex;
use zb_core::Error;

/// What to look for in formula names and aliases.
#[derive(Debug, Clone)]
pub enum SearchQuery {
    /// Plain text, compared after [`simplify`] on both sides, so case and
    /// punctuation do not matter: `PKG_CONFIG` finds `pkg-config`.
    Text(String),
    /// A `/pattern/` query, matched against the names as they are.
    Regex(Regex),
}

impl SearchQuery {
    /// A query wrapped in slashes is a regular expression, as in
    /// `brew search`; anything else is plain text.
    pub fn parse(query: &str) -> Result<Self, Error> {
        if let Some(pattern) = query
            .strip_prefix('/')
            .and_then(|rest| rest.strip_suffix('/'))
        {
            return Regex::new(pattern).map(SearchQuery::Regex).map_err(|e| {
                Error::InvalidArgument {
                    message: format!("'{query}' is not a valid regex: {e}"),
                }
            });
        }

        let text = simplify(query);
        if text.is_empty() {
            return Err(Error::InvalidArgument {
                message: format!("search query '{query}' has no letters or digits to search for"),
            });
        }
        Ok(SearchQuery::Text(text))
    }

    pub fn matches(&self, name: &str) -> bool {
        match self {
            SearchQuery::Text(text) => simplify(name).contains(text.as_str()),
            SearchQuery::Regex(regex) => regex.is_match(name),
        }
    }
}

/// Lowercase `s` and keep only ASCII letters, digits, `@` and `+`, like
/// Homebrew's `simplify_string`.
fn simplify(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '@' || *c == '+')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The formulas whose name, or one of whose aliases, matches `query`.
///
/// `names` pairs every searchable name with the formula it belongs to (a
/// formula's own name pairs with itself). Each formula is listed once, by
/// its own name, sorted by base name with the unversioned formula before its
/// `@` versions, which are in version order.
pub fn search_formula_names<I>(query: &SearchQuery, names: I) -> Vec<String>
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut seen = HashSet::new();
    let mut results: Vec<String> = names
        .into_iter()
        .filter(|(name, _)| query.matches(name))
        .filter_map(|(_, formula)| seen.insert(formula.clone()).then_some(formula))
        .collect();
    results.sort_by(|a, b| compare_formula_names(a, b));
    results
}

fn compare_formula_names(a: &str, b: &str) -> Ordering {
    let (a_base, a_version) = split_version(a);
    let (b_base, b_version) = split_version(b);
    a_base
        .cmp(b_base)
        .then_with(|| match (a_version, b_version) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => compare_versions(a, b),
        })
        .then_with(|| a.cmp(b))
}

fn split_version(name: &str) -> (&str, Option<&str>) {
    match name.split_once('@') {
        Some((base, version)) => (base, Some(version)),
        None => (name, None),
    }
}

/// Compare dotted versions part by part, numerically where both parts are
/// numbers, so `3.9` sorts before `3.10`.
fn compare_versions(a: &str, b: &str) -> Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a), Some(b)) => {
                let order = match (a.parse::<u64>(), b.parse::<u64>()) {
                    (Ok(a), Ok(b)) => a.cmp(&b),
                    _ => a.cmp(b),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, formula)| (name.to_string(), formula.to_string()))
            .collect()
    }

    fn search(query: &str, pairs: &[(&str, &str)]) -> Vec<String> {
        search_formula_names(&SearchQuery::parse(query).unwrap(), names(pairs))
    }

    #[test]
    fn text_query_ignores_case_and_punctuation() {
        let pairs = [
            ("pkgconf", "pkgconf"),
            ("pkg-config", "pkgconf"),
            ("jq", "jq"),
            ("gtk+3", "gtk+3"),
        ];
        assert_eq!(search("PKG_CONFIG", &pairs), ["pkgconf"]);
        assert_eq!(search("Jq", &pairs), ["jq"]);
        assert_eq!(search("k+", &pairs), ["gtk+3"]);
    }

    #[test]
    fn text_query_matches_substrings() {
        let pairs = [
            ("ripgrep", "ripgrep"),
            ("ripgrep-all", "ripgrep-all"),
            ("grep", "grep"),
            ("jq", "jq"),
        ];
        assert_eq!(search("grep", &pairs), ["grep", "ripgrep", "ripgrep-all"]);
    }

    #[test]
    fn alias_matches_list_the_formula_once() {
        let pairs = [
            ("python@3.14", "python@3.14"),
            ("python", "python@3.14"),
            ("python3", "python@3.14"),
            ("pypy", "pypy"),
        ];
        assert_eq!(search("python", &pairs), ["python@3.14"]);
        assert_eq!(search("py", &pairs), ["pypy", "python@3.14"]);
    }

    #[test]
    fn versioned_formulas_sort_after_unversioned_in_version_order() {
        let pairs = [
            ("node@9", "node@9"),
            ("node@22", "node@22"),
            ("node", "node"),
            ("node-build", "node-build"),
            ("node@18", "node@18"),
        ];
        assert_eq!(
            search("node", &pairs),
            ["node", "node@9", "node@18", "node@22", "node-build"]
        );
        let pairs = [
            ("python@3.10", "python@3.10"),
            ("python@3.9", "python@3.9"),
            ("python@3.13", "python@3.13"),
        ];
        assert_eq!(
            search("python", &pairs),
            ["python@3.9", "python@3.10", "python@3.13"]
        );
    }

    #[test]
    fn slash_wrapped_query_is_a_regex() {
        let pairs = [("jq", "jq"), ("jql", "jql"), ("gojq", "gojq")];
        assert_eq!(search("/^jq/", &pairs), ["jq", "jql"]);
        assert_eq!(search("/q$/", &pairs), ["gojq", "jq"]);
        assert_eq!(search("//", &pairs), ["gojq", "jq", "jql"]);
    }

    #[test]
    fn regex_query_is_case_sensitive_like_homebrew() {
        let pairs = [("jq", "jq")];
        assert!(search("/JQ/", &pairs).is_empty());
        assert_eq!(search("/(?i)JQ/", &pairs), ["jq"]);
    }

    #[test]
    fn invalid_regex_is_an_invalid_argument() {
        let err = SearchQuery::parse("/[a/").unwrap_err();
        assert!(matches!(err, Error::InvalidArgument { .. }));
        assert!(err.to_string().contains("not a valid regex"));
    }

    #[test]
    fn query_without_letters_or_digits_is_rejected() {
        for query in ["", "-", "/", "  "] {
            let err = SearchQuery::parse(query).unwrap_err();
            assert!(matches!(err, Error::InvalidArgument { .. }), "{query:?}");
        }
    }

    #[test]
    fn no_match_is_empty() {
        assert!(search("zzz", &[("jq", "jq")]).is_empty());
    }
}
