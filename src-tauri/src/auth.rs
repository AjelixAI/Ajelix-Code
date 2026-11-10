//! Ajelix desktop OIDC authentication.
//!
//! Required Cargo dependencies and features (versions already present in the
//! workspace can be retained):
//! ```toml
//! base64 = "0.22"
//! jsonwebtoken = "9.3"
//! keyring = "2.3"
//! reqwest = { version = "0.12", default-features = false, features = ["charset", "json", "rustls-tls"] }
//! serde = { version = "1", features = ["derive"] }
//! serde_json = "1"
//! sha2 = "0.10"
//! tempfile = "3"
//! tokio = { version = "1", features = ["fs", "io-util", "macros", "net", "rt-multi-thread", "sync", "time"] }
//! uuid = { version = "1", features = ["v4"] }
//! webbrowser = "1"
//! ```
//!
//! Refresh tokens are stored only in the operating-system keyring. Access and
//! ID tokens are never persisted, and `account.json` contains only the fields
//! in [`Account`]. Errors deliberately contain public context, never response
//! bodies, callback parameters, credentials, or third-party error strings.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use keyring::Entry;
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt::{Display, Formatter},
    io::Write,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
    task,
    time::timeout,
};
use uuid::Uuid;

const ISSUER: &str = "https://auth.ajelix.com/";
const DISCOVERY_URL: &str = "https://auth.ajelix.com/.well-known/openid-configuration";
const CLIENT_ID: &str = "ajelix-desktop";
const REDIRECT_URI: &str = "http://127.0.0.1:45871/callback";
const CALLBACK_ADDRESS: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 45_871);
const API_BASE_URL: &str = "https://console.api.ajelix.com/api/v1";
const MODELS_URL: &str = "https://console.api.ajelix.com/api/v1/models";
const TENANT_HEADER: &str = "X-Ajelix-Tenant-Id";
/// Outbound User-Agent for every AjelixCode request. The Cloud API's ledger
/// keys the "code" usage surface on this prefix, so inference calls must carry
/// it too — not just the auth and capability clients.
pub const USER_AGENT: &str = concat!("ajelix-code/", env!("CARGO_PKG_VERSION"));
const KEYRING_SERVICE: &str = "com.ajelix.desktop";
const KEYRING_REFRESH_USER: &str = "oidc-refresh-token";
const ACCOUNT_FILE: &str = "account.json";
const SCOPES: &str = "openid email profile roles org api:read api:manage agent.run inference workflows.run offline_access";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REFRESH_SKEW: Duration = Duration::from_secs(60);
const MAX_CALLBACK_HEADERS: usize = 16 * 1024;
const MAX_DISCOVERY_BODY: usize = 256 * 1024;
const MAX_JWKS_BODY: usize = 1024 * 1024;
const MAX_TOKEN_BODY: usize = 256 * 1024;
const MAX_USERINFO_BODY: usize = 256 * 1024;
const MAX_MODELS_BODY: usize = 4 * 1024 * 1024;
const MAX_ACCOUNT_FILE: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthErrorKind {
    NotSignedIn,
    Configuration,
    Network,
    Timeout,
    PortInUse,
    Callback,
    AuthorizationDenied,
    InvalidState,
    InvalidToken,
    MalformedJwks,
    RefreshRevoked,
    Unauthorized,
    Api,
    ModelParsing,
    Keyring,
    Storage,
    Browser,
    Internal,
}

/// An error whose display and debug representations are safe to return over IPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthError {
    kind: AuthErrorKind,
    message: String,
}

impl AuthError {
    fn new(kind: AuthErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> AuthErrorKind {
        self.kind
    }
}

impl Display for AuthError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AuthError {}

pub type Result<T, E = AuthError> = std::result::Result<T, E>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatus {
    pub signed_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
}

/// Non-secret account metadata. Do not add tokens or claims containing secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSummary {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<i64>,
}

/// Internal engine credentials. This intentionally implements neither `Debug`
/// nor `Serialize`, preventing accidental logging or persistence as JSON.
pub struct ProviderSettings {
    pub base_url: String,
    pub model: String,
    pub access_token: String,
    pub tenant_id: Option<String>,
}

#[derive(Clone)]
struct CachedAccessToken {
    value: String,
    expires_at: Instant,
}

#[derive(Default)]
struct SessionCache {
    access_token: Option<CachedAccessToken>,
    account: Option<Account>,
}

pub struct AuthManager {
    data_dir: PathBuf,
    client: OnceLock<Client>,
    discovery: OnceLock<Discovery>,
    cache: Mutex<SessionCache>,
    /// Serializes refreshes, sign-in replacement, and sign-out. In particular,
    /// only one request may use a rotating refresh token at a time.
    refresh_lock: Mutex<()>,
}

impl AuthManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            client: OnceLock::new(),
            discovery: OnceLock::new(),
            cache: Mutex::new(SessionCache::default()),
            refresh_lock: Mutex::new(()),
        }
    }

    pub async fn status(&self) -> Result<AuthStatus> {
        if read_refresh_token().await?.is_none() {
            let mut cache = self.cache.lock().await;
            cache.access_token = None;
            return Ok(AuthStatus {
                signed_in: false,
                account: None,
            });
        }

        Ok(AuthStatus {
            signed_in: true,
            account: self.account_metadata().await?,
        })
    }

    pub async fn sign_in(&self) -> Result<Account> {
        // Do not allow a refresh or sign-out to race installation of a newly
        // rotated refresh token.
        let _operation = self.refresh_lock.lock().await;
        let discovery = self.discovery().await?;
        let (verifier, challenge) = generate_pkce();
        let state = random_url_token();
        let nonce = random_url_token();

        let listener = TcpListener::bind(CALLBACK_ADDRESS).await.map_err(|error| {
            if error.kind() == std::io::ErrorKind::AddrInUse {
                AuthError::new(
                    AuthErrorKind::PortInUse,
                    "sign-in callback port 45871 is already in use",
                )
            } else {
                AuthError::new(
                    AuthErrorKind::Callback,
                    "cannot start the loopback sign-in listener",
                )
            }
        })?;

        let mut authorization_url = discovery.endpoint(
            &discovery.authorization_endpoint,
            "invalid authorization endpoint in OIDC discovery",
        )?;
        authorization_url
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", CLIENT_ID)
            .append_pair("redirect_uri", REDIRECT_URI)
            .append_pair("scope", SCOPES)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");

        let browser_url = authorization_url.to_string();
        task::spawn_blocking(move || webbrowser::open(&browser_url))
            .await
            .map_err(|_| AuthError::new(AuthErrorKind::Internal, "browser launcher stopped"))?
            .map_err(|_| {
                AuthError::new(
                    AuthErrorKind::Browser,
                    "cannot open the system browser for sign-in",
                )
            })?;

        let code = match timeout(CALLBACK_TIMEOUT, receive_callback(&listener, &state)).await {
            Ok(result) => result?,
            Err(_) => {
                return Err(AuthError::new(
                    AuthErrorKind::Timeout,
                    "timed out waiting for browser sign-in",
                ))
            }
        };

        let token_request = self.client()?.post(discovery.endpoint(
            &discovery.token_endpoint,
            "invalid token endpoint in OIDC discovery",
        )?);
        let response = send(
            token_request.form(&[
                ("grant_type", "authorization_code"),
                ("client_id", CLIENT_ID),
                ("redirect_uri", REDIRECT_URI),
                ("code", code.as_str()),
                ("code_verifier", verifier.as_str()),
            ]),
            "authorization-code exchange failed",
        )
        .await?;
        let token_response = token_response(response, false).await?;
        let id_token = token_response.id_token.as_deref().ok_or_else(|| {
            AuthError::new(
                AuthErrorKind::InvalidToken,
                "token response did not contain an ID token",
            )
        })?;
        let claims = validate_id_token(id_token, &discovery, &self.client()?).await?;
        if claims.nonce.as_deref() != Some(nonce.as_str()) {
            return Err(AuthError::new(
                AuthErrorKind::InvalidToken,
                "ID token nonce validation failed",
            ));
        }
        if claims.sub.is_empty() {
            return Err(AuthError::new(
                AuthErrorKind::InvalidToken,
                "ID token did not contain a subject",
            ));
        }

        let access_token = require_access_token(&token_response)?.to_owned();
        let refresh_token = nonempty(token_response.refresh_token).ok_or_else(|| {
            AuthError::new(
                AuthErrorKind::InvalidToken,
                "token response did not contain a refresh token; offline_access is required",
            )
        })?;
        let account = self
            .load_userinfo(&discovery, &access_token, &claims.sub)
            .await?;
        let cached_token = CachedAccessToken {
            value: access_token,
            expires_at: token_expiry(token_response.expires_in)?,
        };

        // Install credentials only after every remote validation has succeeded.
        // If metadata persistence fails, do not leave an apparently signed-in
        // session with missing or inconsistent account state.
        write_refresh_token(&refresh_token).await?;
        if let Err(error) = write_account(&self.data_dir, &account).await {
            let _ = delete_refresh_token().await;
            self.clear_cache().await;
            return Err(error);
        }

        let mut cache = self.cache.lock().await;
        cache.access_token = Some(cached_token);
        cache.account = Some(account.clone());
        Ok(account)
    }

    pub async fn sign_out(&self) -> Result<()> {
        let _operation = self.refresh_lock.lock().await;
        let refresh_token = read_refresh_token().await.ok().flatten();

        // Revocation is deliberately best effort. Local sign-out must still
        // complete during offline use or when discovery/revocation is unavailable.
        if let Some(refresh_token) = refresh_token {
            if let (Ok(discovery), Ok(client)) = (self.discovery().await, self.client()) {
                if let Some(endpoint) = discovery.revocation_endpoint.as_deref() {
                    if let Ok(endpoint) =
                        discovery.endpoint(endpoint, "invalid revocation endpoint")
                    {
                        let _ = send(
                            client.post(endpoint).form(&[
                                ("client_id", CLIENT_ID),
                                ("token", refresh_token.as_str()),
                                ("token_type_hint", "refresh_token"),
                            ]),
                            "refresh-token revocation failed",
                        )
                        .await;
                    }
                }
            }
        }

        // Attempt both removals even if one fails, and clear memory first so no
        // subsequent API call can reuse the old access token.
        self.clear_cache().await;
        let keyring_result = delete_refresh_token().await;
        let storage_result = remove_account(&self.data_dir).await;
        keyring_result?;
        storage_result
    }

    /// Returns a currently usable access token, refreshing it when necessary.
    /// Concurrent callers share one refresh operation.
    pub async fn access_token(&self) -> Result<String> {
        if let Some(token) = self.usable_cached_token().await {
            return Ok(token);
        }

        let _refresh = self.refresh_lock.lock().await;
        if let Some(token) = self.usable_cached_token().await {
            return Ok(token);
        }
        self.refresh_access_token().await
    }

    /// Obtains a token for one retry after an API rejected `rejected_token`.
    /// If another caller has already refreshed it, that token is reused instead
    /// of performing a second rotating-refresh request.
    pub async fn access_token_for_retry(&self, rejected_token: &str) -> Result<String> {
        let _refresh = self.refresh_lock.lock().await;
        {
            let cache = self.cache.lock().await;
            if let Some(cached) = &cache.access_token {
                if cached.value != rejected_token && token_is_usable(cached.expires_at) {
                    return Ok(cached.value.clone());
                }
            }
        }
        self.refresh_access_token().await
    }

    pub async fn models_list(&self) -> Result<Vec<ModelSummary>> {
        let account = self.account_metadata().await?;
        let tenant = account.and_then(|account| account.tenant_id.or(account.org));
        let mut token = self.access_token().await?;

        for attempt in 0..2 {
            let mut request = self.client()?.get(MODELS_URL).bearer_auth(&token);
            if let Some(tenant) = tenant.as_deref() {
                request = request.header(TENANT_HEADER, tenant);
            }
            let response = send(request, "model-list request failed").await?;
            if response.status() == StatusCode::UNAUTHORIZED && attempt == 0 {
                token = self.access_token_for_retry(&token).await?;
                continue;
            }
            if response.status() == StatusCode::UNAUTHORIZED {
                return Err(AuthError::new(
                    AuthErrorKind::Unauthorized,
                    "model-list request was unauthorized after one token refresh",
                ));
            }
            if !response.status().is_success() {
                return Err(http_error("model-list request failed", response.status()));
            }
            let body = read_body(response, MAX_MODELS_BODY, "model-list response failed").await?;
            return parse_models(&body);
        }

        Err(AuthError::new(
            AuthErrorKind::Internal,
            "model-list retry ended unexpectedly",
        ))
    }

    pub async fn provider_settings(&self, model: impl Into<String>) -> Result<ProviderSettings> {
        let model = model.into();
        if model.trim().is_empty() {
            return Err(AuthError::new(
                AuthErrorKind::Configuration,
                "a model id is required",
            ));
        }
        let account = self.account_metadata().await?;
        let tenant_id = account.and_then(|account| account.tenant_id.or(account.org));
        let access_token = self.access_token().await?;
        Ok(ProviderSettings {
            base_url: API_BASE_URL.to_owned(),
            model,
            access_token,
            tenant_id,
        })
    }

    fn client(&self) -> Result<Client> {
        if let Some(client) = self.client.get() {
            return Ok(client.clone());
        }
        let built = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| {
                AuthError::new(
                    AuthErrorKind::Configuration,
                    "cannot initialize the HTTPS client",
                )
            })?;
        let _ = self.client.set(built.clone());
        Ok(self.client.get().cloned().unwrap_or(built))
    }

    async fn discovery(&self) -> Result<Discovery> {
        if let Some(discovery) = self.discovery.get() {
            return Ok(discovery.clone());
        }
        let response = send(
            self.client()?.get(DISCOVERY_URL),
            "OIDC discovery request failed",
        )
        .await?;
        if !response.status().is_success() {
            return Err(http_error("OIDC discovery failed", response.status()));
        }
        let body = read_body(
            response,
            MAX_DISCOVERY_BODY,
            "OIDC discovery response failed",
        )
        .await?;
        let discovery: Discovery = serde_json::from_slice(&body).map_err(|_| {
            AuthError::new(
                AuthErrorKind::Configuration,
                "OIDC discovery returned malformed metadata",
            )
        })?;
        discovery.validate()?;
        let _ = self.discovery.set(discovery.clone());
        Ok(self.discovery.get().cloned().unwrap_or(discovery))
    }

    async fn load_userinfo(
        &self,
        discovery: &Discovery,
        access_token: &str,
        expected_subject: &str,
    ) -> Result<Account> {
        let endpoint = discovery.endpoint(
            &discovery.userinfo_endpoint,
            "invalid userinfo endpoint in OIDC discovery",
        )?;
        let response = send(
            self.client()?.get(endpoint).bearer_auth(access_token),
            "userinfo request failed",
        )
        .await?;
        if !response.status().is_success() {
            return Err(http_error("userinfo request failed", response.status()));
        }
        let body = read_body(response, MAX_USERINFO_BODY, "userinfo response failed").await?;
        let userinfo: UserInfo = serde_json::from_slice(&body).map_err(|_| {
            AuthError::new(
                AuthErrorKind::InvalidToken,
                "userinfo response was malformed",
            )
        })?;
        if userinfo.sub.is_empty() || userinfo.sub != expected_subject {
            return Err(AuthError::new(
                AuthErrorKind::InvalidToken,
                "userinfo subject does not match the ID token",
            ));
        }

        let (org, org_tenant) = organization(userinfo.org.as_ref());
        Ok(Account {
            subject: userinfo.sub,
            email: nonempty(userinfo.email),
            name: nonempty(userinfo.name).or_else(|| nonempty(userinfo.preferred_username)),
            org,
            tenant_id: nonempty(userinfo.tenant_id).or(org_tenant),
        })
    }

    async fn usable_cached_token(&self) -> Option<String> {
        let cache = self.cache.lock().await;
        cache
            .access_token
            .as_ref()
            .and_then(|token| token_is_usable(token.expires_at).then(|| token.value.clone()))
    }

    /// Called with `refresh_lock` held.
    async fn refresh_access_token(&self) -> Result<String> {
        let refresh_token = read_refresh_token()
            .await?
            .ok_or_else(|| AuthError::new(AuthErrorKind::NotSignedIn, "not signed in"))?;
        let discovery = self.discovery().await?;
        let endpoint = discovery.endpoint(
            &discovery.token_endpoint,
            "invalid token endpoint in OIDC discovery",
        )?;
        let response = send(
            self.client()?.post(endpoint).form(&[
                ("grant_type", "refresh_token"),
                ("client_id", CLIENT_ID),
                ("refresh_token", refresh_token.as_str()),
            ]),
            "access-token refresh failed",
        )
        .await?;

        let token_response = match token_response(response, true).await {
            Ok(token_response) => token_response,
            Err(error) if error.kind() == AuthErrorKind::RefreshRevoked => {
                self.clear_cache().await;
                let _ = delete_refresh_token().await;
                let _ = remove_account(&self.data_dir).await;
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let access_token = require_access_token(&token_response)?.to_owned();
        let expires_at = token_expiry(token_response.expires_in)?;

        // RFC 6749 permits omitting refresh_token when it is unchanged. Persist
        // a supplied rotation before exposing the new access token to callers.
        if let Some(rotated) = nonempty(token_response.refresh_token) {
            if rotated != refresh_token {
                write_refresh_token(&rotated).await?;
            }
        }

        self.cache.lock().await.access_token = Some(CachedAccessToken {
            value: access_token.clone(),
            expires_at,
        });
        Ok(access_token)
    }

    async fn account_metadata(&self) -> Result<Option<Account>> {
        if let Some(account) = self.cache.lock().await.account.clone() {
            return Ok(Some(account));
        }
        let account = read_account(&self.data_dir).await?;
        if let Some(account) = account.clone() {
            self.cache.lock().await.account = Some(account);
        }
        Ok(account)
    }

    async fn clear_cache(&self) {
        let mut cache = self.cache.lock().await;
        cache.access_token = None;
        cache.account = None;
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
    userinfo_endpoint: String,
    #[serde(default)]
    revocation_endpoint: Option<String>,
}

impl Discovery {
    fn validate(&self) -> Result<()> {
        if self.issuer.trim_end_matches('/') != ISSUER.trim_end_matches('/') {
            return Err(AuthError::new(
                AuthErrorKind::Configuration,
                "OIDC discovery returned an unexpected issuer",
            ));
        }
        for (endpoint, message) in [
            (
                self.authorization_endpoint.as_str(),
                "invalid authorization endpoint in OIDC discovery",
            ),
            (
                self.token_endpoint.as_str(),
                "invalid token endpoint in OIDC discovery",
            ),
            (
                self.jwks_uri.as_str(),
                "invalid JWKS endpoint in OIDC discovery",
            ),
            (
                self.userinfo_endpoint.as_str(),
                "invalid userinfo endpoint in OIDC discovery",
            ),
        ] {
            self.endpoint(endpoint, message)?;
        }
        if let Some(endpoint) = self.revocation_endpoint.as_deref() {
            self.endpoint(endpoint, "invalid revocation endpoint in OIDC discovery")?;
        }
        Ok(())
    }

    fn endpoint(&self, endpoint: &str, message: &'static str) -> Result<Url> {
        let url = Url::parse(endpoint)
            .map_err(|_| AuthError::new(AuthErrorKind::Configuration, message))?;
        if url.scheme() != "https" || url.host_str().is_none() || !url.username().is_empty() {
            return Err(AuthError::new(AuthErrorKind::Configuration, message));
        }
        Ok(url)
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    token_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_u64")]
    expires_in: Option<u64>,
    refresh_token: Option<String>,
    id_token: Option<String>,
}

#[derive(Deserialize)]
struct IdTokenClaims {
    sub: String,
    nonce: Option<String>,
}

#[derive(Deserialize)]
struct UserInfo {
    sub: String,
    email: Option<String>,
    name: Option<String>,
    preferred_username: Option<String>,
    tenant_id: Option<String>,
    org: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: Option<String>,
}

fn generate_pkce() -> (String, String) {
    let verifier = random_url_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

fn random_url_token() -> String {
    let mut bytes = [0_u8; 32];
    bytes[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    bytes[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(bytes)
}

fn token_expiry(expires_in: Option<u64>) -> Result<Instant> {
    let seconds = expires_in.filter(|seconds| *seconds > 0).ok_or_else(|| {
        AuthError::new(
            AuthErrorKind::InvalidToken,
            "token response did not contain a positive expires_in",
        )
    })?;
    Instant::now()
        .checked_add(Duration::from_secs(seconds))
        .ok_or_else(|| AuthError::new(AuthErrorKind::InvalidToken, "token expiry is out of range"))
}

fn token_is_usable(expires_at: Instant) -> bool {
    should_refresh_at(Instant::now(), expires_at).is_none()
}

/// Returns the cached value's usable lifetime; `None` means refresh is needed.
fn should_refresh_at(now: Instant, expires_at: Instant) -> Option<Duration> {
    let refresh_at = expires_at.checked_sub(REFRESH_SKEW)?;
    if now >= refresh_at {
        None
    } else {
        refresh_at.checked_duration_since(now)
    }
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn require_access_token(response: &TokenResponse) -> Result<&str> {
    if response
        .token_type
        .as_deref()
        .is_none_or(|kind| !kind.eq_ignore_ascii_case("bearer"))
    {
        return Err(AuthError::new(
            AuthErrorKind::InvalidToken,
            "token response did not use the Bearer token type",
        ));
    }
    response
        .access_token
        .as_deref()
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| {
            AuthError::new(
                AuthErrorKind::InvalidToken,
                "token response did not contain an access token",
            )
        })
}

async fn validate_id_token(
    id_token: &str,
    discovery: &Discovery,
    client: &Client,
) -> Result<IdTokenClaims> {
    let header = decode_header(id_token).map_err(|_| {
        AuthError::new(AuthErrorKind::InvalidToken, "ID token header was malformed")
    })?;
    if header.alg != Algorithm::RS256 {
        return Err(AuthError::new(
            AuthErrorKind::InvalidToken,
            "ID token must be signed with RS256",
        ));
    }

    let jwks_url = discovery.endpoint(&discovery.jwks_uri, "invalid JWKS endpoint")?;
    let response = send(client.get(jwks_url), "JWKS request failed").await?;
    if !response.status().is_success() {
        return Err(http_error("JWKS request failed", response.status()));
    }
    let body = read_body(response, MAX_JWKS_BODY, "JWKS response failed").await?;
    let jwks: JwkSet = serde_json::from_slice(&body)
        .map_err(|_| AuthError::new(AuthErrorKind::MalformedJwks, "IdP JWKS was malformed"))?;
    if jwks.keys.is_empty() {
        return Err(AuthError::new(
            AuthErrorKind::MalformedJwks,
            "IdP JWKS did not contain any keys",
        ));
    }

    let key = match header.kid.as_deref() {
        Some(kid) => jwks
            .keys
            .iter()
            .find(|key| key.common.key_id.as_deref() == Some(kid)),
        None if jwks.keys.len() == 1 => jwks.keys.first(),
        None => None,
    }
    .ok_or_else(|| {
        AuthError::new(
            AuthErrorKind::InvalidToken,
            "ID token signing key was not found in the IdP JWKS",
        )
    })?;
    let decoding_key = DecodingKey::from_jwk(key).map_err(|_| {
        AuthError::new(
            AuthErrorKind::MalformedJwks,
            "IdP JWKS contained an unusable signing key",
        )
    })?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_issuer(&[discovery.issuer.as_str()]);
    validation.set_audience(&[CLIENT_ID]);
    validation.validate_exp = true;
    validation.validate_nbf = true;
    validation.leeway = 60;
    decode::<IdTokenClaims>(id_token, &decoding_key, &validation)
        .map(|data| data.claims)
        .map_err(|_| {
            AuthError::new(
                AuthErrorKind::InvalidToken,
                "ID token signature, issuer, audience, or time validation failed",
            )
        })
}

async fn send(request: RequestBuilder, context: &'static str) -> Result<Response> {
    request.send().await.map_err(|error| {
        if error.is_timeout() {
            AuthError::new(AuthErrorKind::Timeout, context)
        } else {
            AuthError::new(AuthErrorKind::Network, context)
        }
    })
}

async fn read_body(mut response: Response, limit: usize, context: &'static str) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(AuthError::new(AuthErrorKind::Network, context));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        if error.is_timeout() {
            AuthError::new(AuthErrorKind::Timeout, context)
        } else {
            AuthError::new(AuthErrorKind::Network, context)
        }
    })? {
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(AuthError::new(AuthErrorKind::Network, context));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn token_response(response: Response, refresh: bool) -> Result<TokenResponse> {
    if !response.status().is_success() {
        return Err(token_http_error(response, refresh).await);
    }
    let body = read_body(response, MAX_TOKEN_BODY, "token response failed").await?;
    serde_json::from_slice(&body).map_err(|_| {
        AuthError::new(
            AuthErrorKind::InvalidToken,
            "token endpoint returned malformed JSON",
        )
    })
}

async fn token_http_error(response: Response, refresh: bool) -> AuthError {
    let status = response.status();
    // Error bodies are parsed only for the public OAuth error code and are never
    // included in the returned error, even if a server echoes sensitive values.
    let body = read_body(response, MAX_TOKEN_BODY, "token request failed")
        .await
        .ok();
    token_error_from_parts(status, body.as_deref(), refresh)
}

fn token_error_from_parts(status: StatusCode, body: Option<&[u8]>, refresh: bool) -> AuthError {
    let oauth_error = body
        .and_then(|body| serde_json::from_slice::<OAuthError>(body).ok())
        .and_then(|body| body.error);
    if refresh
        && (status == StatusCode::UNAUTHORIZED
            || matches!(
                oauth_error.as_deref(),
                Some("invalid_grant" | "invalid_token")
            ))
    {
        AuthError::new(
            AuthErrorKind::RefreshRevoked,
            "sign-in expired or was revoked; sign in again",
        )
    } else {
        http_error("token request failed", status)
    }
}

fn http_error(context: &'static str, status: StatusCode) -> AuthError {
    AuthError::new(
        AuthErrorKind::Api,
        format!("{context} (HTTP {})", status.as_u16()),
    )
}

async fn receive_callback(listener: &TcpListener, expected_state: &str) -> Result<String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|_| {
            AuthError::new(AuthErrorKind::Callback, "loopback callback listener failed")
        })?;
        let request = match read_callback_request(&mut stream).await {
            Ok(request) => request,
            Err(error) => {
                let _ = write_callback_response(&mut stream, 400, "Invalid sign-in callback").await;
                return Err(error);
            }
        };
        let url = match callback_url(&request) {
            Ok(Some(url)) => url,
            Ok(None) => {
                let _ = write_callback_response(&mut stream, 404, "Not found").await;
                continue;
            }
            Err(error) => {
                let _ = write_callback_response(&mut stream, 400, "Invalid sign-in callback").await;
                return Err(error);
            }
        };

        let parameters = CallbackParameters::parse(&url)?;
        if parameters.state.as_deref() != Some(expected_state) {
            let _ = write_callback_response(&mut stream, 400, "State validation failed").await;
            return Err(AuthError::new(
                AuthErrorKind::InvalidState,
                "sign-in callback state validation failed",
            ));
        }
        if parameters.error.is_some() {
            let _ =
                write_callback_response(&mut stream, 400, "Authorization was not completed").await;
            return Err(AuthError::new(
                AuthErrorKind::AuthorizationDenied,
                "identity provider did not complete authorization",
            ));
        }
        let code = nonempty(parameters.code).ok_or_else(|| {
            AuthError::new(
                AuthErrorKind::Callback,
                "sign-in callback did not contain a code",
            )
        })?;
        let _ = write_callback_response(
            &mut stream,
            200,
            "Authorization received. Return to Ajelix.",
        )
        .await;
        return Ok(code);
    }
}

async fn read_callback_request(stream: &mut TcpStream) -> Result<String> {
    let mut bytes = Vec::with_capacity(1024);
    let mut buffer = [0_u8; 1024];
    loop {
        let count = stream.read(&mut buffer).await.map_err(|_| {
            AuthError::new(AuthErrorKind::Callback, "cannot read the loopback callback")
        })?;
        if count == 0 {
            return Err(AuthError::new(
                AuthErrorKind::Callback,
                "loopback callback closed before its headers arrived",
            ));
        }
        bytes.extend_from_slice(&buffer[..count]);
        if bytes.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if bytes.len() > MAX_CALLBACK_HEADERS {
            return Err(AuthError::new(
                AuthErrorKind::Callback,
                "loopback callback headers were too large",
            ));
        }
    }
    let headers = std::str::from_utf8(&bytes).map_err(|_| {
        AuthError::new(
            AuthErrorKind::Callback,
            "loopback callback was not valid HTTP",
        )
    })?;
    let request_line = headers
        .lines()
        .next()
        .ok_or_else(|| AuthError::new(AuthErrorKind::Callback, "loopback callback was empty"))?;
    let mut parts = request_line.split_whitespace();
    if parts.next() != Some("GET") {
        return Err(AuthError::new(
            AuthErrorKind::Callback,
            "loopback callback must use GET",
        ));
    }
    parts
        .next()
        .map(ToOwned::to_owned)
        .ok_or_else(|| AuthError::new(AuthErrorKind::Callback, "loopback callback had no target"))
}

async fn write_callback_response(stream: &mut TcpStream, status: u16, text: &str) -> Result<()> {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Ajelix sign-in</title></head><body><p>{text}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.map_err(|_| {
        AuthError::new(
            AuthErrorKind::Callback,
            "cannot answer the loopback callback",
        )
    })?;
    stream.shutdown().await.map_err(|_| {
        AuthError::new(
            AuthErrorKind::Callback,
            "cannot close the loopback callback",
        )
    })
}

fn callback_url(target: &str) -> Result<Option<Url>> {
    if !target.starts_with('/') {
        return Err(AuthError::new(
            AuthErrorKind::Callback,
            "loopback callback target was invalid",
        ));
    }
    let url = Url::parse(&format!("http://127.0.0.1:45871{target}")).map_err(|_| {
        AuthError::new(AuthErrorKind::Callback, "loopback callback URL was invalid")
    })?;
    if url.path() != "/callback" {
        return Ok(None);
    }
    Ok(Some(url))
}

struct CallbackParameters {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

impl CallbackParameters {
    fn parse(url: &Url) -> Result<Self> {
        let mut state = None;
        let mut code = None;
        let mut error = None;
        for (name, value) in url.query_pairs() {
            let slot = match name.as_ref() {
                "state" => &mut state,
                "code" => &mut code,
                "error" => &mut error,
                _ => continue,
            };
            if slot.is_some() {
                return Err(AuthError::new(
                    AuthErrorKind::Callback,
                    "sign-in callback contained duplicate parameters",
                ));
            }
            *slot = Some(value.into_owned());
        }
        Ok(Self { state, code, error })
    }
}

async fn read_refresh_token() -> Result<Option<String>> {
    task::spawn_blocking(|| {
        let entry = Entry::new(KEYRING_SERVICE, KEYRING_REFRESH_USER).map_err(|_| {
            AuthError::new(
                AuthErrorKind::Keyring,
                "cannot access the OS credential store",
            )
        })?;
        match entry.get_password() {
            Ok(value) => Ok(nonempty(Some(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(AuthError::new(
                AuthErrorKind::Keyring,
                "cannot read the Ajelix credential from the OS credential store",
            )),
        }
    })
    .await
    .map_err(|_| {
        AuthError::new(
            AuthErrorKind::Internal,
            "credential-store operation stopped",
        )
    })?
}

async fn write_refresh_token(refresh_token: &str) -> Result<()> {
    let refresh_token = refresh_token.to_owned();
    task::spawn_blocking(move || {
        let entry = Entry::new(KEYRING_SERVICE, KEYRING_REFRESH_USER).map_err(|_| {
            AuthError::new(
                AuthErrorKind::Keyring,
                "cannot access the OS credential store",
            )
        })?;
        entry.set_password(&refresh_token).map_err(|_| {
            AuthError::new(AuthErrorKind::Keyring, "cannot store the Ajelix credential")
        })
    })
    .await
    .map_err(|_| {
        AuthError::new(
            AuthErrorKind::Internal,
            "credential-store operation stopped",
        )
    })?
}

async fn delete_refresh_token() -> Result<()> {
    task::spawn_blocking(|| {
        let entry = Entry::new(KEYRING_SERVICE, KEYRING_REFRESH_USER).map_err(|_| {
            AuthError::new(
                AuthErrorKind::Keyring,
                "cannot access the OS credential store",
            )
        })?;
        match entry.delete_password() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(AuthError::new(
                AuthErrorKind::Keyring,
                "cannot remove the Ajelix credential from the OS credential store",
            )),
        }
    })
    .await
    .map_err(|_| {
        AuthError::new(
            AuthErrorKind::Internal,
            "credential-store operation stopped",
        )
    })?
}

async fn write_account(data_dir: &Path, account: &Account) -> Result<()> {
    let data_dir = data_dir.to_owned();
    let bytes = serde_json::to_vec(account)
        .map_err(|_| AuthError::new(AuthErrorKind::Storage, "cannot encode account metadata"))?;
    task::spawn_blocking(move || fsync_account(&data_dir, &bytes))
        .await
        .map_err(|_| AuthError::new(AuthErrorKind::Internal, "account-storage operation stopped"))?
}

fn fsync_account(data_dir: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(data_dir).map_err(|_| {
        AuthError::new(
            AuthErrorKind::Storage,
            "cannot create the application data directory",
        )
    })?;
    let mut file = NamedTempFile::new_in(data_dir).map_err(|_| {
        AuthError::new(
            AuthErrorKind::Storage,
            "cannot create temporary account metadata",
        )
    })?;
    file.write_all(bytes)
        .map_err(|_| AuthError::new(AuthErrorKind::Storage, "cannot write account metadata"))?;
    file.as_file()
        .sync_all()
        .map_err(|_| AuthError::new(AuthErrorKind::Storage, "cannot sync account metadata"))?;
    file.persist(data_dir.join(ACCOUNT_FILE))
        .map_err(|_| AuthError::new(AuthErrorKind::Storage, "cannot replace account metadata"))?;
    Ok(())
}

async fn read_account(data_dir: &Path) -> Result<Option<Account>> {
    let path = data_dir.join(ACCOUNT_FILE);
    let metadata = match fs::metadata(&path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(AuthError::new(
                AuthErrorKind::Storage,
                "cannot inspect account metadata",
            ))
        }
    };
    if metadata.len() > MAX_ACCOUNT_FILE {
        return Err(AuthError::new(
            AuthErrorKind::Storage,
            "account metadata is too large",
        ));
    }
    let bytes = fs::read(&path)
        .await
        .map_err(|_| AuthError::new(AuthErrorKind::Storage, "cannot read account metadata"))?;
    if bytes.len() as u64 > MAX_ACCOUNT_FILE {
        return Err(AuthError::new(
            AuthErrorKind::Storage,
            "account metadata is too large",
        ));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| AuthError::new(AuthErrorKind::Storage, "account metadata is malformed"))
}

async fn remove_account(data_dir: &Path) -> Result<()> {
    match fs::remove_file(data_dir.join(ACCOUNT_FILE)).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(AuthError::new(
            AuthErrorKind::Storage,
            "cannot remove account metadata",
        )),
    }
}

fn organization(value: Option<&serde_json::Value>) -> (Option<String>, Option<String>) {
    match value {
        Some(serde_json::Value::String(org)) => (nonempty(Some(org.clone())), None),
        Some(serde_json::Value::Object(org)) => {
            let string = |name: &str| {
                org.get(name)
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
                    .and_then(|value| nonempty(Some(value)))
            };
            let tenant = string("tenantId")
                .or_else(|| string("tenant_id"))
                .or_else(|| string("id"));
            let org = string("id")
                .or_else(|| string("slug"))
                .or_else(|| string("name"));
            (org, tenant)
        }
        _ => (None, None),
    }
}

fn parse_models(body: &[u8]) -> Result<Vec<ModelSummary>> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| {
        AuthError::new(
            AuthErrorKind::ModelParsing,
            "model-list response was not valid JSON",
        )
    })?;
    let entries = match &value {
        serde_json::Value::Array(entries) => entries,
        serde_json::Value::Object(object) => object
            .get("data")
            .and_then(serde_json::Value::as_array)
            .or_else(|| object.get("models").and_then(serde_json::Value::as_array))
            .ok_or_else(|| {
                AuthError::new(
                    AuthErrorKind::ModelParsing,
                    "model-list response did not contain a model array",
                )
            })?,
        _ => {
            return Err(AuthError::new(
                AuthErrorKind::ModelParsing,
                "model-list response had an unexpected shape",
            ))
        }
    };

    let mut models = Vec::new();
    for entry in entries {
        let Some(object) = entry.as_object() else {
            continue;
        };
        let Some(id) = object
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.trim().is_empty())
        else {
            continue;
        };
        if models.iter().any(|model: &ModelSummary| model.id == id) {
            continue;
        }
        let name = object
            .get("display_name")
            .or_else(|| object.get("displayName"))
            .or_else(|| object.get("name"))
            .and_then(serde_json::Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(ToOwned::to_owned);
        let owned_by = object
            .get("owned_by")
            .or_else(|| object.get("ownedBy"))
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);
        let created = object.get("created").and_then(|created| {
            created.as_i64().or_else(|| {
                created
                    .as_str()
                    .and_then(|created| created.parse::<i64>().ok())
            })
        });
        models.push(ModelSummary {
            id: id.to_owned(),
            name,
            owned_by,
            created,
        });
    }
    Ok(models)
}

fn deserialize_optional_u64<'de, D>(deserializer: D) -> std::result::Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumberOrString {
        Number(u64),
        String(String),
    }

    let value = Option::<NumberOrString>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(NumberOrString::Number(number)) => Ok(Some(number)),
        Some(NumberOrString::String(number)) => number
            .parse::<u64>()
            .map(Some)
            .map_err(|_| serde::de::Error::custom("expires_in must be a non-negative integer")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_has_s256_shape_and_rfc_challenge() {
        let (verifier, challenge) = generate_pkce();
        assert_eq!(verifier.len(), 43);
        assert_eq!(challenge.len(), 43);
        assert!(verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
        assert!(challenge
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
        assert!(!challenge.contains('='));

        let (_, known_challenge) = {
            let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            (verifier, challenge)
        };
        assert_eq!(
            known_challenge,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn token_refresh_decision_applies_expiry_skew() {
        let now = Instant::now();
        assert!(should_refresh_at(now, now + Duration::from_secs(3600)).is_some());
        assert!(should_refresh_at(now, now + Duration::from_secs(61)).is_some());
        assert!(should_refresh_at(now, now + Duration::from_secs(60)).is_none());
        assert!(should_refresh_at(now, now + Duration::from_secs(30)).is_none());
        assert!(should_refresh_at(now, now).is_none());
    }

    #[test]
    fn model_parser_accepts_openai_and_tolerant_shapes() {
        let models = parse_models(
            br#"{
                "object":"list",
                "data":[
                    {"id":"gpt-a","object":"model","created":1730000000,"owned_by":"ajelix"},
                    {"id":"gpt-b","created":"1730000001","display_name":"GPT B"},
                    {"id":"gpt-a","name":"duplicate ignored"},
                    {"name":"missing id is ignored"},
                    null
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "gpt-a");
        assert_eq!(models[0].created, Some(1_730_000_000));
        assert_eq!(models[0].owned_by.as_deref(), Some("ajelix"));
        assert_eq!(models[1].name.as_deref(), Some("GPT B"));
        assert_eq!(models[1].created, Some(1_730_000_001));

        let bare = parse_models(br#"[{"id":"model-1"}]"#).unwrap();
        assert_eq!(bare.len(), 1);
        assert!(parse_models(br#"{"data":{}}"#).is_err());
    }

    #[test]
    fn token_errors_redact_response_secrets() {
        let secret = "a-refresh-token-that-must-not-leak";
        let body = format!(
            r#"{{"error":"server_error","error_description":"echoed {secret}","refresh_token":"{secret}"}}"#
        );
        let error = token_error_from_parts(
            StatusCode::INTERNAL_SERVER_ERROR,
            Some(body.as_bytes()),
            false,
        );
        let rendered = format!("{error:?} {error}");
        assert!(!rendered.contains(secret));
        assert!(!rendered.contains("error_description"));
        assert!(!rendered.contains("refresh_token"));
        assert!(rendered.contains("HTTP 500"));

        let revoked = token_error_from_parts(
            StatusCode::BAD_REQUEST,
            Some(br#"{"error":"invalid_grant","refresh_token":"secret"}"#),
            true,
        );
        assert_eq!(revoked.kind(), AuthErrorKind::RefreshRevoked);
        assert!(!format!("{revoked:?} {revoked}").contains("secret"));
    }

    #[test]
    fn expires_in_accepts_json_numbers_and_strings() {
        let numeric: TokenResponse =
            serde_json::from_str(r#"{"access_token":"a","token_type":"Bearer","expires_in":3600}"#)
                .unwrap();
        let string: TokenResponse = serde_json::from_str(
            r#"{"access_token":"a","token_type":"Bearer","expires_in":"3600"}"#,
        )
        .unwrap();
        assert_eq!(numeric.expires_in, Some(3600));
        assert_eq!(string.expires_in, Some(3600));
    }
}
