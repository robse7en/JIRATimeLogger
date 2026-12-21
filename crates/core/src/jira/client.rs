//! The Jira API trait and its `reqwest` implementation.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{ACCEPT, HeaderMap, RETRY_AFTER};
use reqwest::{Response, StatusCode};
use thiserror::Error;
use url::Url;

use super::auth::{JiraCredentials, JiraSession, SiteUrl, TokenKind};
use super::models::{JiraUser, TenantInfo};

/// What went wrong talking to Jira. Each message says what happened and what to do.
#[derive(Debug, Error)]
pub enum JiraError {
    /// 401: wrong email or token, an expired token, or a scoped token sent to the site URL.
    #[error(
        "Jira didn't accept the email and API token. Check both, and that the token hasn't expired. \
         If you created a scoped token, set the token type to Scoped."
    )]
    Unauthorized,
    /// 403: signed in, but not allowed to do this.
    #[error(
        "Jira accepted the token but refused the request. Check that your account can use this site, \
         and that a scoped token has the scopes it needs."
    )]
    Forbidden,
    /// 404: there's no Jira Cloud site (or API) at the address.
    #[error("No Jira Cloud site was found at that address. Check the site URL.")]
    SiteNotFound,
    /// 429: too many requests.
    #[error("Jira is limiting requests right now. {}", retry_hint(*.retry_after))]
    RateLimited {
        /// How long Jira asked us to wait, from the `Retry-After` header.
        retry_after: Option<Duration>,
    },
    /// The request took longer than the configured timeout.
    #[error("Jira didn't respond in time. Check your connection and try again.")]
    Timeout,
    /// The request couldn't be sent or the connection failed.
    #[error("Couldn't reach Jira. Check your internet connection and the site URL.")]
    Network(#[source] reqwest::Error),
    /// Any other non-success status.
    #[error("Jira returned an unexpected response (HTTP {status}). Try again later.")]
    UnexpectedStatus {
        /// The HTTP status code.
        status: u16,
    },
    /// The response body wasn't what we expected.
    #[error("Jira's response couldn't be read. Try again later.")]
    InvalidResponse(#[source] reqwest::Error),
    /// The HTTP client couldn't be created.
    #[error("Couldn't set up the HTTP client. Restart the app and try again.")]
    ClientSetup(#[source] reqwest::Error),
}

fn retry_hint(retry_after: Option<Duration>) -> String {
    match retry_after {
        Some(wait) => format!("Try again in {} seconds.", wait.as_secs().max(1)),
        None => "Try again in a minute.".to_owned(),
    }
}

/// The Jira Cloud REST calls the app makes.
#[async_trait]
pub trait JiraApi: Send + Sync {
    /// Works out where requests for these credentials go: the site itself for a classic token,
    /// or the `api.atlassian.com` gateway (looking up the site's cloud ID) for a scoped token.
    async fn connect(&self, credentials: &JiraCredentials) -> Result<JiraSession, JiraError>;

    /// Returns the signed-in user (`GET /rest/api/3/myself`).
    async fn myself(&self, session: &JiraSession) -> Result<JiraUser, JiraError>;
}

/// Settings for [`ReqwestJiraClient`].
#[derive(Debug, Clone)]
pub struct JiraClientConfig {
    /// The Atlassian API gateway that scoped tokens go through. Tests point it at a mock server.
    pub gateway_base: Url,
    /// How long one request may take, from connecting to the end of the body.
    pub timeout: Duration,
}

impl Default for JiraClientConfig {
    fn default() -> Self {
        Self {
            gateway_base: Url::parse("https://api.atlassian.com/")
                .unwrap_or_else(|_| unreachable!("constant URL is valid")),
            timeout: Duration::from_secs(20),
        }
    }
}

/// [`JiraApi`] over HTTPS with `reqwest` and rustls.
pub struct ReqwestJiraClient {
    http: reqwest::Client,
    gateway_base: Url,
}

impl ReqwestJiraClient {
    /// Creates the client.
    pub fn new(config: JiraClientConfig) -> Result<Self, JiraError> {
        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .user_agent(concat!("jira-time-logger/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(JiraError::ClientSetup)?;
        Ok(Self {
            http,
            gateway_base: config.gateway_base,
        })
    }

    async fn cloud_id(&self, site: &SiteUrl) -> Result<String, JiraError> {
        let url = join(site.as_url(), "_edge/tenant_info")?;
        let response = self
            .http
            .get(url)
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(map_send_error)?;
        let info: TenantInfo = check_status(response)?
            .json()
            .await
            .map_err(JiraError::InvalidResponse)?;
        Ok(info.cloud_id)
    }

    /// `{gateway}/ex/jira/{cloudId}/`. Each segment is percent-encoded by `url`.
    fn gateway_api_base(&self, cloud_id: &str) -> Url {
        let mut url = self.gateway_base.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.pop_if_empty().extend(["ex", "jira", cloud_id, ""]);
        }
        url
    }
}

#[async_trait]
impl JiraApi for ReqwestJiraClient {
    async fn connect(&self, credentials: &JiraCredentials) -> Result<JiraSession, JiraError> {
        let api_base = match credentials.kind {
            TokenKind::Classic => credentials.site.as_url().clone(),
            TokenKind::Scoped => {
                let cloud_id = self.cloud_id(&credentials.site).await?;
                self.gateway_api_base(&cloud_id)
            }
        };
        Ok(JiraSession::new(
            api_base,
            credentials.email.clone(),
            credentials.token.clone(),
        ))
    }

    async fn myself(&self, session: &JiraSession) -> Result<JiraUser, JiraError> {
        let url = join(session.api_base(), "rest/api/3/myself")?;
        // reqwest marks the Basic auth header as sensitive, so it's redacted from its Debug output.
        let response = self
            .http
            .get(url)
            .basic_auth(session.email(), Some(session.token().expose()))
            .header(ACCEPT, "application/json")
            .send()
            .await
            .map_err(map_send_error)?;
        check_status(response)?
            .json()
            .await
            .map_err(JiraError::InvalidResponse)
    }
}

fn join(base: &Url, path: &str) -> Result<Url, JiraError> {
    // Both inputs are under our control (validated site URL, constant paths), so a failure
    // here means the base wasn't a real site; report it as such.
    base.join(path).map_err(|_| JiraError::SiteNotFound)
}

fn map_send_error(error: reqwest::Error) -> JiraError {
    if error.is_timeout() {
        JiraError::Timeout
    } else {
        JiraError::Network(error)
    }
}

fn check_status(response: Response) -> Result<Response, JiraError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(match status {
        StatusCode::UNAUTHORIZED => JiraError::Unauthorized,
        StatusCode::FORBIDDEN => JiraError::Forbidden,
        StatusCode::NOT_FOUND => JiraError::SiteNotFound,
        StatusCode::TOO_MANY_REQUESTS => JiraError::RateLimited {
            retry_after: retry_after(response.headers()),
        },
        other => JiraError::UnexpectedStatus {
            status: other.as_u16(),
        },
    })
}

/// Jira sends `Retry-After` in seconds. The HTTP-date form isn't used by Jira, so it's ignored.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gateway_base_includes_the_cloud_id_and_ends_in_a_slash() {
        let client = ReqwestJiraClient::new(JiraClientConfig::default()).unwrap();
        let base = client.gateway_api_base("fff89a1a-52c8-11e5-91b2-3c15c2bd8caa-ecosystem");
        assert_eq!(
            base.as_str(),
            "https://api.atlassian.com/ex/jira/fff89a1a-52c8-11e5-91b2-3c15c2bd8caa-ecosystem/"
        );
    }

    #[test]
    fn a_cloud_id_cannot_escape_its_path_segment() {
        let client = ReqwestJiraClient::new(JiraClientConfig::default()).unwrap();
        let base = client.gateway_api_base("../../evil");
        assert!(
            base.as_str()
                .starts_with("https://api.atlassian.com/ex/jira/")
        );
        assert!(!base.path().contains("/../"));
    }

    #[test]
    fn rate_limit_message_says_how_long_to_wait() {
        let error = JiraError::RateLimited {
            retry_after: Some(Duration::from_secs(30)),
        };
        assert!(error.to_string().contains("30 seconds"));
    }
}
