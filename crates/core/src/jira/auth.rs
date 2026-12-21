//! Credentials and the validated site URL.

use std::fmt;

use thiserror::Error;
use url::{Host, Url};

/// Which kind of Atlassian API token the user has.
///
/// Classic tokens call the site URL directly. Scoped tokens are rejected there with a 401 and
/// must go through the `api.atlassian.com` gateway instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TokenKind {
    /// A classic (unscoped) API token.
    #[default]
    Classic,
    /// A scoped API token, sent through the Atlassian API gateway.
    Scoped,
}

impl TokenKind {
    /// The value stored in the settings table.
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Classic => "classic",
            TokenKind::Scoped => "scoped",
        }
    }

    /// Reads a stored value. Returns `None` for anything unrecognised.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "classic" => Some(TokenKind::Classic),
            "scoped" => Some(TokenKind::Scoped),
            _ => None,
        }
    }
}

/// An Atlassian API token.
///
/// `Debug` never prints the value, so a token can't leak into logs or error output by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiToken(String);

impl ApiToken {
    /// Wraps a token value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The raw token, for the `Authorization` header and the credential store only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiToken(<redacted>)")
    }
}

/// Why a site URL was rejected. The message is shown next to the field.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SiteUrlError {
    /// Nothing was entered.
    #[error("Enter your Jira site URL, for example https://yourcompany.atlassian.net.")]
    Empty,
    /// The text isn't a URL with a host name.
    #[error(
        "That isn't a valid URL. Use the address of your Jira site, for example https://yourcompany.atlassian.net."
    )]
    Invalid,
    /// The URL uses plain `http` for a remote host.
    #[error("Use an https:// address. Your email and token would otherwise be sent unencrypted.")]
    NotHttps,
    /// The URL has a user name or password in it.
    #[error(
        "Remove the user name or password from the URL. Enter them in the email and token fields instead."
    )]
    HasCredentials,
}

/// A validated Jira Cloud site URL, reduced to its origin (`https://yourcompany.atlassian.net/`).
///
/// Any path, query or fragment is dropped, so a URL pasted from a Jira page works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteUrl(Url);

impl SiteUrl {
    /// Validates what the user typed. A missing scheme is taken to mean `https://`.
    ///
    /// Plain `http` is only accepted for loopback hosts (local test servers), because Basic
    /// credentials are sent to this address.
    pub fn parse(input: &str) -> Result<Self, SiteUrlError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(SiteUrlError::Empty);
        }
        let with_scheme = if trimmed.contains("://") {
            trimmed.to_owned()
        } else {
            format!("https://{trimmed}")
        };
        let mut url = Url::parse(&with_scheme).map_err(|_| SiteUrlError::Invalid)?;
        let Some(host) = url.host() else {
            return Err(SiteUrlError::Invalid);
        };
        match url.scheme() {
            "https" => {}
            "http" if is_loopback(&host) => {}
            "http" => return Err(SiteUrlError::NotHttps),
            _ => return Err(SiteUrlError::Invalid),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(SiteUrlError::HasCredentials);
        }
        url.set_path("/");
        url.set_query(None);
        url.set_fragment(None);
        Ok(Self(url))
    }

    /// The URL, always ending in `/`.
    pub fn as_url(&self) -> &Url {
        &self.0
    }

    /// The URL as text, always ending in `/`.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => name.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

/// Everything needed to sign in to a Jira Cloud site.
#[derive(Debug, Clone)]
pub struct JiraCredentials {
    /// The Jira site.
    pub site: SiteUrl,
    /// The Atlassian account email.
    pub email: String,
    /// The API token.
    pub token: ApiToken,
    /// Whether the token is classic or scoped.
    pub kind: TokenKind,
}

/// Credentials with the token kind resolved to the base URL that API requests go to.
#[derive(Debug, Clone)]
pub struct JiraSession {
    api_base: Url,
    email: String,
    token: ApiToken,
}

impl JiraSession {
    /// Creates a session. `api_base` must end in `/`; REST paths are joined onto it.
    pub fn new(api_base: Url, email: String, token: ApiToken) -> Self {
        Self {
            api_base,
            email,
            token,
        }
    }

    /// The base URL that REST paths such as `rest/api/3/myself` are joined onto.
    pub fn api_base(&self) -> &Url {
        &self.api_base
    }

    /// The Atlassian account email.
    pub fn email(&self) -> &str {
        &self.email
    }

    /// The API token.
    pub fn token(&self) -> &ApiToken {
        &self.token
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_host_name_is_taken_as_https() {
        let site = SiteUrl::parse("yourcompany.atlassian.net").unwrap();
        assert_eq!(site.as_str(), "https://yourcompany.atlassian.net/");
    }

    #[test]
    fn a_url_copied_from_a_jira_page_is_reduced_to_the_site() {
        // People paste whatever is in the address bar; the API lives at the site root.
        let site = SiteUrl::parse(
            " https://yourcompany.atlassian.net/jira/software/projects/DG/boards/1?x=1#top ",
        )
        .unwrap();
        assert_eq!(site.as_str(), "https://yourcompany.atlassian.net/");
    }

    #[test]
    fn plain_http_is_refused_for_remote_sites_because_credentials_would_travel_unencrypted() {
        assert_eq!(
            SiteUrl::parse("http://yourcompany.atlassian.net"),
            Err(SiteUrlError::NotHttps)
        );
    }

    #[test]
    fn plain_http_is_allowed_for_loopback_test_servers() {
        assert!(SiteUrl::parse("http://127.0.0.1:8080").is_ok());
        assert!(SiteUrl::parse("http://localhost:8080").is_ok());
    }

    #[test]
    fn credentials_embedded_in_the_url_are_refused() {
        assert_eq!(
            SiteUrl::parse("https://me:secret@yourcompany.atlassian.net"),
            Err(SiteUrlError::HasCredentials)
        );
    }

    #[test]
    fn empty_and_malformed_input_is_refused() {
        assert_eq!(SiteUrl::parse("   "), Err(SiteUrlError::Empty));
        assert_eq!(SiteUrl::parse("https://"), Err(SiteUrlError::Invalid));
        assert_eq!(
            SiteUrl::parse("ftp://yourcompany.atlassian.net"),
            Err(SiteUrlError::Invalid)
        );
    }

    #[test]
    fn debug_output_never_contains_the_token() {
        let token = ApiToken::new("ATATT3xFfGF0-secret");
        let credentials = JiraCredentials {
            site: SiteUrl::parse("yourcompany.atlassian.net").unwrap(),
            email: "me@example.com".into(),
            token,
            kind: TokenKind::Classic,
        };
        assert!(!format!("{credentials:?}").contains("secret"));
    }

    #[test]
    fn token_kind_round_trips_through_its_stored_value() {
        for kind in [TokenKind::Classic, TokenKind::Scoped] {
            assert_eq!(TokenKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(TokenKind::parse("other"), None);
    }
}
