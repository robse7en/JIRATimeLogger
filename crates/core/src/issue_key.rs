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
