//! Saving and testing the Jira connection, with fake Jira and credential store.
// Test files may unwrap: a panic is a test failure. clippy.toml only covers #[test] functions.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jtl_core::connection::{ConnectionError, ConnectionForm, ConnectionService, keys};
use jtl_core::jira::{
    ApiToken, JiraApi, JiraCredentials, JiraError, JiraSession, JiraUser, TokenKind,
};
use jtl_core::secrets::{SecretError, SecretStore};
use jtl_core::store::{SettingsRepo, SqliteSettingsRepo, StoreError, open_database};
use url::Url;

#[derive(Default)]
struct FakeSettings(Mutex<HashMap<String, String>>);

impl SettingsRepo for FakeSettings {
    fn get(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }

    fn set_many(&self, entries: &[(&str, &str)]) -> Result<(), StoreError> {
        let mut map = self.0.lock().unwrap();
        for (key, value) in entries {
            map.insert((*key).to_owned(), (*value).to_owned());
        }
        Ok(())
    }
}

#[derive(Default)]
struct FakeSecrets {
    token: Mutex<Option<ApiToken>>,
    fail_saves: bool,
}

impl SecretStore for FakeSecrets {
    fn load_token(&self) -> Result<Option<ApiToken>, SecretError> {
        Ok(self.token.lock().unwrap().clone())
    }

    fn save_token(&self, token: &ApiToken) -> Result<(), SecretError> {
        if self.fail_saves {
            return Err(SecretError::Unavailable("locked".into()));
        }
        *self.token.lock().unwrap() = Some(token.clone());
        Ok(())
    }
}

/// Records the credentials it was asked to connect with and answers as configured.
#[derive(Default)]
struct FakeJira {
    connected_with: Mutex<Vec<JiraCredentials>>,
    reject: bool,
}

#[async_trait]
impl JiraApi for FakeJira {
    async fn connect(&self, credentials: &JiraCredentials) -> Result<JiraSession, JiraError> {
        self.connected_with
            .lock()
            .unwrap()
            .push(credentials.clone());
        Ok(JiraSession::new(
            credentials.site.as_url().clone(),
            credentials.email.clone(),
            credentials.token.clone(),
        ))
    }

    async fn myself(&self, _session: &JiraSession) -> Result<JiraUser, JiraError> {
        if self.reject {
            return Err(JiraError::Unauthorized);
        }
        Ok(JiraUser {
            account_id: "acc-1".into(),
            display_name: "Sam Taylor".into(),
            email_address: None,
        })
    }
}

struct Fixture {
    settings: Arc<FakeSettings>,
    secrets: Arc<FakeSecrets>,
    jira: Arc<FakeJira>,
    service: ConnectionService,
}

fn fixture_with(secrets: FakeSecrets, jira: FakeJira) -> Fixture {
    let settings = Arc::new(FakeSettings::default());
    let secrets = Arc::new(secrets);
    let jira = Arc::new(jira);
    let service = ConnectionService::new(settings.clone(), secrets.clone(), jira.clone());
    Fixture {
        settings,
        secrets,
        jira,
        service,
    }
}

fn fixture() -> Fixture {
    fixture_with(FakeSecrets::default(), FakeJira::default())
}

fn form(token: Option<&str>) -> ConnectionForm {
    ConnectionForm {
        site_url: "yourcompany.atlassian.net".into(),
        email: "sam@example.com".into(),
        token_kind: TokenKind::Classic,
        token: token.map(ApiToken::new),
    }
}

fn saved_token(fixture: &Fixture) -> Option<String> {
    fixture
        .secrets
        .load_token()
        .unwrap()
        .map(|token| token.expose().to_owned())
}

#[test]
fn saving_puts_the_token_in_the_credential_store_and_the_rest_in_settings() {
    let fixture = fixture();

    fixture.service.save(&form(Some("tok-1"))).unwrap();

    assert_eq!(saved_token(&fixture).as_deref(), Some("tok-1"));
    let saved = fixture.service.load().unwrap();
    assert_eq!(saved.site_url, "https://yourcompany.atlassian.net/");
    assert_eq!(saved.email, "sam@example.com");
    assert!(saved.has_token);
}

#[test]
fn the_token_is_never_written_to_the_database() {
    // The token must live only in the OS credential store (CLAUDE.md, "Secrets").
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jtl.db");
    let settings = Arc::new(SqliteSettingsRepo::new(open_database(&path).unwrap()));
    let service = ConnectionService::new(
        settings,
        Arc::new(FakeSecrets::default()),
        Arc::new(FakeJira::default()),
    );

    service
        .save(&form(Some("very-secret-token-value")))
        .unwrap();

    let conn = rusqlite::Connection::open(&path).unwrap();
    let mut statement = conn
        .prepare("select s.key, s.value from setting s")
        .unwrap();
    let rows: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!rows.is_empty());
    assert!(
        rows.iter()
            .all(|(key, value)| !value.contains("very-secret") && !key.contains("token_value")),
        "{rows:?}"
    );
}

#[test]
fn saving_with_a_blank_token_keeps_the_saved_one() {
    // The token field is left blank when a token is already saved; that must not erase it.
    let fixture = fixture();
    fixture.service.save(&form(Some("tok-1"))).unwrap();

    let mut changed = form(None);
    changed.email = "sam.taylor@example.com".into();
    fixture.service.save(&changed).unwrap();

    assert_eq!(saved_token(&fixture).as_deref(), Some("tok-1"));
    assert_eq!(
        fixture.service.load().unwrap().email,
        "sam.taylor@example.com"
    );
}

#[test]
fn invalid_fields_are_all_reported_and_nothing_is_saved() {
    let fixture = fixture();
    let bad = ConnectionForm {
        site_url: "http://yourcompany.atlassian.net".into(),
        email: "not-an-email".into(),
        token_kind: TokenKind::Classic,
        token: None,
    };

    let Err(ConnectionError::Invalid(errors)) = fixture.service.save(&bad) else {
        panic!("expected field errors");
    };

    assert!(errors.site_url.is_some());
    assert!(errors.email.is_some());
    assert!(errors.token.is_some());
    assert!(fixture.settings.0.lock().unwrap().is_empty());
    assert_eq!(saved_token(&fixture), None);
}

#[test]
fn if_the_credential_store_fails_the_settings_are_left_unchanged() {
    let fixture = fixture_with(
        FakeSecrets {
            fail_saves: true,
            ..FakeSecrets::default()
        },
        FakeJira::default(),
    );

    let result = fixture.service.save(&form(Some("tok-1")));

    assert!(matches!(result, Err(ConnectionError::Secret(_))));
    assert!(
        fixture
            .settings
            .0
            .lock()
            .unwrap()
            .get(keys::SITE_URL)
            .is_none()
    );
}

#[tokio::test]
async fn testing_uses_a_newly_typed_token_without_saving_it() {
    // People try a new token before committing to it.
    let fixture = fixture();
    fixture.service.save(&form(Some("old-token"))).unwrap();

    let user = fixture
        .service
        .test(&form(Some("new-token")))
        .await
        .unwrap();

    assert_eq!(user.display_name, "Sam Taylor");
    let used = fixture.jira.connected_with.lock().unwrap();
    assert_eq!(used[0].token.expose(), "new-token");
    assert_eq!(saved_token(&fixture).as_deref(), Some("old-token"));
}

#[tokio::test]
async fn testing_with_a_blank_token_uses_the_saved_one() {
    let fixture = fixture();
    fixture.service.save(&form(Some("saved-token"))).unwrap();

    fixture.service.test(&form(None)).await.unwrap();

    let used = fixture.jira.connected_with.lock().unwrap();
    assert_eq!(used[0].token.expose(), "saved-token");
}

#[tokio::test]
async fn testing_without_any_token_never_calls_jira() {
    let fixture = fixture();

    let result = fixture.service.test(&form(None)).await;

    assert!(matches!(result, Err(ConnectionError::Invalid(errors)) if errors.token.is_some()));
    assert!(fixture.jira.connected_with.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_chosen_token_kind_reaches_jira() {
    let fixture = fixture();
    let mut scoped = form(Some("tok"));
    scoped.token_kind = TokenKind::Scoped;

    fixture.service.test(&scoped).await.unwrap();

    assert_eq!(
        fixture.jira.connected_with.lock().unwrap()[0].kind,
        TokenKind::Scoped
    );
}

#[tokio::test]
async fn a_rejected_token_is_reported_as_a_jira_error() {
    let fixture = fixture_with(
        FakeSecrets::default(),
        FakeJira {
            reject: true,
            ..FakeJira::default()
        },
    );

    let result = fixture.service.test(&form(Some("tok"))).await;

    assert!(matches!(
        result,
        Err(ConnectionError::Jira(JiraError::Unauthorized))
    ));
}

#[tokio::test]
async fn the_startup_check_does_nothing_until_the_connection_is_set_up() {
    let fixture = fixture();

    let user = fixture.service.test_saved().await.unwrap();

    assert_eq!(user, None);
    assert!(fixture.jira.connected_with.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_startup_check_signs_in_with_the_saved_settings() {
    let fixture = fixture();
    let mut scoped = form(Some("tok"));
    scoped.token_kind = TokenKind::Scoped;
    fixture.service.save(&scoped).unwrap();

    let user = fixture.service.test_saved().await.unwrap();

    assert_eq!(user.map(|u| u.display_name).as_deref(), Some("Sam Taylor"));
    let used = fixture.jira.connected_with.lock().unwrap();
    assert_eq!(used[0].kind, TokenKind::Scoped);
    assert_eq!(
        used[0].site.as_url(),
        &Url::parse("https://yourcompany.atlassian.net/").unwrap()
    );
}
