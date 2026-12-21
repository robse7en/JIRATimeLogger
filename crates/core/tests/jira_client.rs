//! The Jira client against a mock server: token routing and how failures are reported.
// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use jtl_core::jira::{
    ApiToken, JiraApi, JiraClientConfig, JiraCredentials, JiraError, ReqwestJiraClient, SiteUrl,
    TokenKind,
};
use serde_json::json;
use url::Url;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const EMAIL: &str = "sam@example.com";
const TOKEN: &str = "test-token";
// "sam@example.com:test-token", base64-encoded.
const BASIC_AUTH: &str = "Basic c2FtQGV4YW1wbGUuY29tOnRlc3QtdG9rZW4=";

fn myself_body() -> serde_json::Value {
    json!({ "accountId": "5b10ac8d82e05b22cc7d4ef5", "displayName": "Sam Taylor", "emailAddress": EMAIL })
}

fn client(gateway: &MockServer, timeout: Duration) -> ReqwestJiraClient {
    ReqwestJiraClient::new(JiraClientConfig {
        gateway_base: Url::parse(&gateway.uri()).unwrap(),
        timeout,
    })
    .unwrap()
}

fn credentials(site: &MockServer, kind: TokenKind) -> JiraCredentials {
    JiraCredentials {
        site: SiteUrl::parse(&site.uri()).unwrap(),
        email: EMAIL.into(),
        token: ApiToken::new(TOKEN),
        kind,
    }
}

async fn sign_in(
    site: &MockServer,
    gateway: &MockServer,
    kind: TokenKind,
) -> Result<String, JiraError> {
    let client = client(gateway, Duration::from_secs(5));
    let session = client.connect(&credentials(site, kind)).await?;
    Ok(client.myself(&session).await?.display_name)
}

#[tokio::test]
async fn a_classic_token_calls_the_site_directly_with_basic_auth() {
    let site = MockServer::start().await;
    let gateway = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/myself"))
        .and(header("authorization", BASIC_AUTH))
        .respond_with(ResponseTemplate::new(200).set_body_json(myself_body()))
        .expect(1)
        .mount(&site)
        .await;

    let name = sign_in(&site, &gateway, TokenKind::Classic).await.unwrap();

    assert_eq!(name, "Sam Taylor");
    assert!(gateway.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_scoped_token_goes_through_the_gateway_with_the_sites_cloud_id() {
    // Scoped tokens get a 401 from the site URL, so they must never be sent there.
    let site = MockServer::start().await;
    let gateway = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/_edge/tenant_info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "cloudId": "abc-123" })))
        .expect(1)
        .mount(&site)
        .await;
    Mock::given(method("GET"))
        .and(path("/rest/api/3/myself"))
        .respond_with(ResponseTemplate::new(401))
        .expect(0)
        .mount(&site)
        .await;
    Mock::given(method("GET"))
        .and(path("/ex/jira/abc-123/rest/api/3/myself"))
        .and(header("authorization", BASIC_AUTH))
        .respond_with(ResponseTemplate::new(200).set_body_json(myself_body()))
        .expect(1)
        .mount(&gateway)
        .await;

    let name = sign_in(&site, &gateway, TokenKind::Scoped).await.unwrap();

    assert_eq!(name, "Sam Taylor");
}

#[tokio::test]
async fn an_unknown_site_is_reported_as_not_found_for_a_scoped_token() {
    let site = MockServer::start().await;
    let gateway = MockServer::start().await;
    Mock::given(path("/_edge/tenant_info"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&site)
        .await;

    let error = sign_in(&site, &gateway, TokenKind::Scoped)
        .await
        .unwrap_err();

    assert!(matches!(error, JiraError::SiteNotFound), "{error:?}");
}

async fn classic_sign_in_answered_with(response: ResponseTemplate) -> JiraError {
    let site = MockServer::start().await;
    let gateway = MockServer::start().await;
    Mock::given(path("/rest/api/3/myself"))
        .respond_with(response)
        .mount(&site)
        .await;
    sign_in(&site, &gateway, TokenKind::Classic)
        .await
        .unwrap_err()
}

#[tokio::test]
async fn a_401_asks_the_user_to_check_their_email_and_token() {
    let error = classic_sign_in_answered_with(ResponseTemplate::new(401)).await;
    assert!(matches!(error, JiraError::Unauthorized), "{error:?}");
    // A scoped token sent as classic also gets a 401, so the message must point at the token type.
    assert!(error.to_string().contains("Scoped"));
}

#[tokio::test]
async fn a_403_is_reported_as_forbidden() {
    let error = classic_sign_in_answered_with(ResponseTemplate::new(403)).await;
    assert!(matches!(error, JiraError::Forbidden), "{error:?}");
}

#[tokio::test]
async fn a_429_passes_on_how_long_jira_asked_us_to_wait() {
    let error = classic_sign_in_answered_with(
        ResponseTemplate::new(429).insert_header("Retry-After", "30"),
    )
    .await;
    assert!(
        matches!(error, JiraError::RateLimited { retry_after: Some(wait) } if wait == Duration::from_secs(30)),
        "{error:?}"
    );
}

#[tokio::test]
async fn an_unexpected_status_keeps_its_code() {
    let error = classic_sign_in_answered_with(ResponseTemplate::new(503)).await;
    assert!(
        matches!(error, JiraError::UnexpectedStatus { status: 503 }),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_slow_response_times_out_instead_of_hanging() {
    let site = MockServer::start().await;
    let gateway = MockServer::start().await;
    Mock::given(path("/rest/api/3/myself"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(myself_body())
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&site)
        .await;
    let client = client(&gateway, Duration::from_millis(200));

    let session = client
        .connect(&credentials(&site, TokenKind::Classic))
        .await
        .unwrap();
    let error = client.myself(&session).await.unwrap_err();

    assert!(matches!(error, JiraError::Timeout), "{error:?}");
}

#[tokio::test]
async fn a_body_that_is_not_a_user_is_an_invalid_response() {
    let error = classic_sign_in_answered_with(
        ResponseTemplate::new(200).set_body_string("<html>login</html>"),
    )
    .await;
    assert!(matches!(error, JiraError::InvalidResponse(_)), "{error:?}");
}
