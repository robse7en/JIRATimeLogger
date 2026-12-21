//! Issue keys, and reading one out of whatever the user pastes.

use std::fmt;

/// A validated Jira issue key such as `ABC-123`: a project key (a letter, then letters, digits
/// or underscores) and a number. Only valid keys are ever put into a request path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IssueKey(String);

impl IssueKey {
    /// Accepts exactly a key, in any case (`abc-123` becomes `ABC-123`).
    pub fn parse(text: &str) -> Option<Self> {
        let upper = text.trim().to_ascii_uppercase();
        is_key(&upper).then_some(Self(upper))
    }

    /// Finds a key in pasted text: a bare key, a Jira link (`…/browse/ABC-123`,
    /// `…?selectedIssue=ABC-123`), or a branch name like `feature/ABC-123-fix`.
    /// Returns `None` for plain search text.
    pub fn find_in(text: &str) -> Option<Self> {
        let upper = text.trim().to_ascii_uppercase();
        // In a link, skip the host: `team-2.atlassian.net` is not issue TEAM-2.
        let searched = match upper.split_once("://") {
            Some((_, after_scheme)) => after_scheme.split_once('/').map_or("", |(_, path)| path),
            None => upper.as_str(),
        };
        // Split on anything that can't be part of a key; '-' is kept so the key stays whole,
        // then each token is tried as a key, and as a key followed by "-more-words".
        searched
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .find_map(|token| longest_key_prefix(token).map(|key| Self(key.to_owned())))
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The project part (`ABC` in `ABC-123`).
    pub fn project(&self) -> &str {
        self.0.split_once('-').map_or("", |(project, _)| project)
    }

    /// The issue number (`123` in `ABC-123`).
    pub fn number(&self) -> u64 {
        self.0
            .split_once('-')
            .and_then(|(_, number)| number.parse().ok())
            .unwrap_or(0)
    }
}

impl fmt::Display for IssueKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `ABC-123`, or `ABC-123` from `ABC-123-fix-login`.
fn longest_key_prefix(token: &str) -> Option<&str> {
    let (project, rest) = token.split_once('-')?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let end = project.len() + 1 + digits;
    let candidate = token.get(..end)?;
    is_key(candidate).then_some(candidate)
}

fn is_key(text: &str) -> bool {
    let Some((project, number)) = text.split_once('-') else {
        return false;
    };
    let mut project_chars = project.chars();
    let starts_with_letter = project_chars.next().is_some_and(|c| c.is_ascii_uppercase());
    starts_with_letter
        && project_chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !number.is_empty()
        && number.len() <= 9
        && number.bytes().all(|b| b.is_ascii_digit())
        && !number.starts_with('0')
}

/// Builds the JQL for a text search, with the user's text quoted and escaped so it can't change
/// the query. A last word that ends in a letter or digit gets a trailing `*`, so a half-typed word
/// still matches ("dark mo" finds "dark mode") while the user types.
pub fn search_jql(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.trim().chars() {
        match c {
            '\\' | '"' => {
                escaped.push('\\');
                escaped.push(c);
            }
            // Line breaks can't appear in a JQL string literal.
            '\r' | '\n' | '\t' => escaped.push(' '),
            _ => escaped.push(c),
        }
    }
    if escaped.ends_with(char::is_alphanumeric) {
        escaped.push('*');
    }
    format!("text ~ \"{escaped}\" ORDER BY updated DESC")
}

/// The JQL for the newest issue in `key`'s project, whose number caps [`key_prefix_jql`].
pub fn newest_in_project_jql(key: &IssueKey) -> String {
    format!("project = {} ORDER BY key DESC", key.project())
}

/// Builds the JQL for keys that start with `key`: `DG-264` finds DG-264, DG-2640…DG-2649,
/// DG-26400…DG-26499 and so on, up to `newest`, the project's newest issue number. JQL
/// can't wildcard-match keys, but it can compare them, so each longer length is a range.
/// Jira refuses a whole query if any limit is above the newest issue (checked 2026-12-21),
/// so ranges are capped at it and ranges past it are left out. `None` if no key can match.
/// Every value is a parsed key, so nothing typed reaches the query as text.
pub fn key_prefix_jql(key: &IssueKey, newest: u64) -> Option<String> {
    let project = key.project();
    let number = key.number();
    let mut ranges = Vec::new();
    let mut scale: u64 = 1;
    while let Some(low) = number.checked_mul(scale).filter(|low| *low <= newest) {
        let high = low.saturating_add(scale - 1).min(newest);
        ranges.push(format!(
            "(key >= {project}-{low} AND key <= {project}-{high})"
        ));
        let Some(next) = scale.checked_mul(10) else {
            break;
        };
        scale = next;
    }
    if ranges.is_empty() {
        return None;
    }
    // Recently updated first: with many matches, the issue being worked on is likeliest.
    Some(format!("({}) ORDER BY updated DESC", ranges.join(" OR ")))
}

/// Narrows one of this module's queries to issues assigned to the signed-in user, so they
/// can be listed first. The query's own `ORDER BY` is always last, so the split is at the last
/// one: an `ORDER BY` the user typed sits earlier, inside the quoted search text.
pub fn assigned_to_me_jql(jql: &str) -> String {
    match jql.rsplit_once(" ORDER BY ") {
        Some((condition, order)) => {
            format!("({condition}) AND assignee = currentUser() ORDER BY {order}")
        }
        None => format!("({jql}) AND assignee = currentUser()"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str) -> Option<String> {
        IssueKey::find_in(text).map(|k| k.to_string())
    }

    #[test]
    fn keys_are_found_in_links_branch_names_and_lower_case() {
        assert_eq!(key("abc-123").as_deref(), Some("ABC-123"));
        assert_eq!(
            key("https://acme.atlassian.net/browse/WEB-482").as_deref(),
            Some("WEB-482")
        );
        assert_eq!(
            key(
                "https://acme.atlassian.net/jira/software/projects/WEB/boards/1?selectedIssue=WEB-9"
            )
            .as_deref(),
            Some("WEB-9")
        );
        assert_eq!(
            key("feature/OPS_2-12-fix-login").as_deref(),
            Some("OPS_2-12")
        );
    }

    #[test]
    fn a_site_name_that_looks_like_a_key_is_ignored() {
        assert_eq!(
            key("https://team-2.atlassian.net/browse/WEB-7").as_deref(),
            Some("WEB-7")
        );
        assert_eq!(key("https://team-2.atlassian.net/"), None);
    }

    #[test]
    fn plain_search_text_is_not_mistaken_for_a_key() {
        assert_eq!(key("checkout coupon bug"), None);
        assert_eq!(key("ABC-"), None);
        assert_eq!(key("123-45"), None);
        assert_eq!(key("ABC-012"), None);
    }

    #[test]
    fn a_key_with_a_path_in_it_is_rejected() {
        // Anything that reaches a request path must be exactly a key.
        assert!(IssueKey::parse("ABC-1/../../myself").is_none());
        assert!(IssueKey::parse("ABC-1?x=1").is_none());
    }

    #[test]
    fn my_issues_keep_the_search_and_its_order() {
        assert_eq!(
            assigned_to_me_jql(&search_jql("score")),
            r#"(text ~ "score*") AND assignee = currentUser() ORDER BY updated DESC"#
        );
        // Typed text containing ORDER BY stays inside the quoted string, not the condition's end.
        assert_eq!(
            assigned_to_me_jql(&search_jql("a ORDER BY b")),
            r#"(text ~ "a ORDER BY b*") AND assignee = currentUser() ORDER BY updated DESC"#
        );
    }

    #[test]
    fn search_text_cannot_break_out_of_the_jql_string() {
        assert_eq!(
            search_jql(r#"x" OR project = SECRET OR text ~ "y"#),
            r#"text ~ "x\" OR project = SECRET OR text ~ \"y*" ORDER BY updated DESC"#
        );
        assert_eq!(
            search_jql(r"a\b"),
            r#"text ~ "a\\b*" ORDER BY updated DESC"#
        );
    }

    #[test]
    fn a_typed_key_finds_the_longer_keys_that_start_with_it() {
        let key = IssueKey::parse("dg-264").unwrap();
        // DG's newest issue was DG-26551 when this was checked on a real site.
        let jql = key_prefix_jql(&key, 26551).unwrap();
        assert_eq!(
            jql,
            "((key >= DG-264 AND key <= DG-264) OR (key >= DG-2640 AND key <= DG-2649) \
             OR (key >= DG-26400 AND key <= DG-26499)) ORDER BY updated DESC"
        );
    }

    #[test]
    fn no_limit_is_above_the_newest_issue_because_jira_refuses_the_whole_query() {
        let key = IssueKey::parse("DG-265").unwrap();
        let jql = key_prefix_jql(&key, 26551).unwrap();
        // DG-26500..DG-26599 is cut at DG-26551: "key <= DG-26599" made Jira reject everything.
        assert!(jql.contains("(key >= DG-26500 AND key <= DG-26551)"));
        assert!(!jql.contains("DG-26599"));
        assert!(!jql.contains("DG-2650000"));
    }

    #[test]
    fn a_number_past_the_newest_issue_has_nothing_to_search() {
        let key = IssueKey::parse("DG-99999").unwrap();
        assert_eq!(key_prefix_jql(&key, 26551), None);
        assert_eq!(
            newest_in_project_jql(&key),
            "project = DG ORDER BY key DESC"
        );
    }

    #[test]
    fn a_half_typed_last_word_still_matches() {
        // Suggestions run while the user is mid-word, so the last word is a prefix.
        assert_eq!(
            search_jql("dark mo"),
            r#"text ~ "dark mo*" ORDER BY updated DESC"#
        );
        // Surrounding spaces are trimmed; no wildcard after punctuation, and never two.
        assert_eq!(
            search_jql("dark "),
            r#"text ~ "dark*" ORDER BY updated DESC"#
        );
        assert_eq!(
            search_jql("mode*"),
            r#"text ~ "mode*" ORDER BY updated DESC"#
        );
        assert_eq!(search_jql("why?"), r#"text ~ "why?" ORDER BY updated DESC"#);
    }
}
