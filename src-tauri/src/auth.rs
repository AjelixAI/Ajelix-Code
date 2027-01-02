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
/// Realtime dictation endpoint. It is a WebSocket under `/cloud/v1`, the
/// platform surface — NOT `/api/v1`, which is the OpenAI-compatible proxy and
/// has no speech routes.
pub const SPEECH_REALTIME_URL: &str =
    "https://console.api.ajelix.com/cloud/v1/speech/realtime";
const MODELS_URL: &str = "https://console.api.ajelix.com/api/v1/models";
/// The PLATFORM catalog (the same one Cloud Chat reads), not the gateway.
///
/// The gateway is a proxy: it answers "which ids will answer a request" and
/// knows nothing about the platform's taxonomy. `category` — Agentic, Audio,
/// Retrieval, Vision, Image, Decision — lives in the platform database and is
/// only exposed here. Without it a picker cannot tell a reasoning model from an
/// automatic-speech recogniser, so ASR and rerankers were offered as agents.
const OFFICIAL_MODELS_URL: &str = "https://console.api.ajelix.com/cloud/v1/llm/official";
const BILLING_SUMMARY_URL: &str = "https://console.api.ajelix.com/cloud/v1/billing/summary";
/// Outbound User-Agent for every AjelixCode request. The Cloud API's ledger
/// keys the "code" usage surface on this prefix, so inference calls must carry
/// it too — not just the auth and capability clients.
pub const USER_AGENT: &str = concat!("ajelix-code/", env!("CARGO_PKG_VERSION"));
const KEYRING_SERVICE: &str = "com.ajelix.desktop";
const KEYRING_REFRESH_USER: &str = "oidc-refresh-token";
const KEYRING_ACCESS_USER: &str = "oidc-access-token";
const ACCOUNT_FILE: &str = "account.json";
/// Zero-config environment variable for authenticating Ajelix Cloud in CI/CD,
/// containers, and headless SSH sessions without interactive OIDC sign-in.
pub const ENV_API_KEY_VAR: &str = "AJELIX_API_KEY";

/// Reads `AJELIX_API_KEY` from the process environment when non-empty.
pub fn env_api_key() -> Option<String> {
    env_api_key_from(std::env::var(ENV_API_KEY_VAR).ok().as_deref())
}

fn env_api_key_from(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .map(ToOwned::to_owned)
}
const SCOPES: &str = "openid email profile roles org api:read api:manage agent.run inference workflows.run offline_access";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(15 * 60);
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
pub struct BillingSeatTier {
    #[serde(default)]
    pub tier: i32,
    #[serde(default)]
    pub count: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingSummary {
    #[serde(default)]
    pub needs_subscription_setup: bool,
    #[serde(default)]
    pub billing_mode: String,
    #[serde(default)]
    pub billing_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_manage_billing: Option<bool>,
    #[serde(default)]
    pub credit_balance_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_use_ai: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_subscription: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance_used_pct: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seats: Vec<BillingSeatTier>,
}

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
    /// The model's context window, when the gateway reports one.
    ///
    /// This is the AUTHORITATIVE source: a hardcoded table in the client goes
    /// stale the moment a model is redeployed with a different `max-model-len`.
    /// The field was being parsed past and discarded, which is why every model
    /// fell back to a hardcoded 128k.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
    /// The platform's model grouping: Agentic, Decision, Retrieval, Vision,
    /// Audio, Image.
    ///
    /// NOT reported by the OpenAI-compatible gateway — `/v1/models` returns only
    /// id/created/owned_by/window — so it is joined on from the platform
    /// catalog. Without it a picker cannot tell a reasoning model from an
    /// automatic-speech recogniser, which is how ASR and rerankers ended up
    /// offered as agent models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Longest reply the deployment allows. The platform catalog publishes it;
    /// the gateway does not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<usize>,
}

/// Internal engine credentials. This intentionally implements neither `Debug`
/// nor `Serialize`, preventing accidental logging or persistence as JSON.
pub struct ProviderSettings {
    pub base_url: String,
    pub model: String,
    pub access_token: String,
    // No tenant field. The bearer token already identifies the tenant and the
    // platform rejects a header that disagrees with its org claim (403). A field
    // here is how that header kept coming back.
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

pub struct DeviceAuthorization {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Deserialize)]
struct DeviceAuthorizationResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    #[serde(default = "default_device_expires")]
    expires_in: u64,
    #[serde(default = "default_device_interval")]
    interval: u64,
}

fn default_device_expires() -> u64 {
    600
}
fn default_device_interval() -> u64 {
    5
}

pub struct PendingSignIn {
    authorization_url: String,
    verifier: String,
    state: String,
    nonce: String,
    discovery: Discovery,
    listener: Option<TcpListener>,
}

impl PendingSignIn {
    pub fn authorization_url(&self) -> &str {
        &self.authorization_url
    }

    pub fn expected_state(&self) -> &str {
        &self.state
    }

    pub fn take_listener(&mut self) -> Option<TcpListener> {
        self.listener.take()
    }
}

/// Returns `true` when running inside an SSH session or a headless Linux
/// environment with no local GUI display.
pub fn is_headless_or_ssh() -> bool {
    if std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_CLIENT").is_some()
        || std::env::var_os("SSH_TTY").is_some()
    {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        // `sudo su` / `sudo -i` strips SSH_* env vars; MobaXterm X11 forwarding
        // sets DISPLAY=localhost:10.0 which is a remote X11 tunnel, not a local desktop.
        if std::env::var_os("SUDO_USER").is_some() {
            return true;
        }
        let display = std::env::var("DISPLAY").unwrap_or_default();
        let trimmed = display.trim();
        let is_x11_forwarding =
            trimmed.starts_with("localhost:") || trimmed.starts_with("127.0.0.1:");
        let has_local_display = !trimmed.is_empty() && !is_x11_forwarding;
        let has_wayland = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        if !has_local_display && !has_wayland {
            return true;
        }
    }
    false
}

/// Best-effort attempt to open `url` in the local desktop browser.
pub async fn try_open_browser(url: String) -> bool {
    task::spawn_blocking(move || webbrowser::open(&url))
        .await
        .ok()
        .and_then(|r| r.ok())
        .is_some()
}

/// Waits for a loopback OIDC redirect on `listener` and validates `expected_state`.
pub async fn wait_for_callback_code(
    listener: TcpListener,
    expected_state: String,
) -> Result<String> {
    match timeout(CALLBACK_TIMEOUT, receive_callback(&listener, &expected_state)).await {
        Ok(result) => result,
        Err(_) => Err(AuthError::new(
            AuthErrorKind::Timeout,
            "timed out waiting for browser sign-in",
        )),
    }
}

/// Extracts and validates the authorization `code` from a callback URL pasted
/// by the user (e.g. `http://127.0.0.1:45871/callback?code=...&state=...`) in
/// an SSH or headless terminal session.
pub fn extract_code_from_callback_url(pasted: &str, expected_state: &str) -> Result<String> {
    let trimmed = pasted.trim();
    if trimmed.is_empty() {
        return Err(AuthError::new(
            AuthErrorKind::Callback,
            "callback URL was empty",
        ));
    }
    let url = Url::parse(trimmed).map_err(|_| {
        AuthError::new(
            AuthErrorKind::Callback,
            "please paste the full callback URL starting with http://127.0.0.1:45871/callback?...",
        )
    })?;
    let parameters = CallbackParameters::parse(&url)?;
    if parameters.state.as_deref() != Some(expected_state) {
        return Err(AuthError::new(
            AuthErrorKind::InvalidState,
            "sign-in callback state validation failed (make sure you pasted the URL from this login attempt)",
        ));
    }
    if parameters.error.is_some() {
        return Err(AuthError::new(
            AuthErrorKind::AuthorizationDenied,
            "identity provider did not complete authorization",
        ));
    }
    nonempty(parameters.code).ok_or_else(|| {
        AuthError::new(
            AuthErrorKind::Callback,
            "sign-in callback URL did not contain a code parameter",
        )
    })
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
        if env_api_key().is_some() {
            let account = self.account_metadata().await.ok().flatten().or_else(|| {
                Some(Account {
                    subject: "api-key".to_owned(),
                    email: None,
                    name: Some("API key".to_owned()),
                    org: None,
                    tenant_id: None,
                })
            });
            return Ok(AuthStatus {
                signed_in: true,
                account,
            });
        }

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

    /// Starts an RFC 8628 Device Authorization flow (`POST /connect/device`).
    /// Ideal for SSH and headless terminals: the user opens a short URL
    /// (`https://auth.ajelix.com/device`) and types an 8-character code with
    /// zero copy/paste required.
    pub async fn begin_device_sign_in(&self) -> Result<DeviceAuthorization> {
        let discovery = self.discovery().await?;
        let device_endpoint = discovery
            .device_authorization_endpoint
            .as_deref()
            .unwrap_or("https://auth.ajelix.com/connect/device");
        let url = discovery.endpoint(
            device_endpoint,
            "invalid device_authorization_endpoint in OIDC discovery",
        )?;
        let response = send(
            self.client()?.post(url).form(&[
                ("client_id", CLIENT_ID),
                ("scope", SCOPES),
            ]),
            "device authorization request failed",
        )
        .await?;
        if !response.status().is_success() {
            return Err(AuthError::new(
                AuthErrorKind::Api,
                format!(
                    "device authorization endpoint returned HTTP {}",
                    response.status().as_u16()
                ),
            ));
        }
        let body = read_body(response, MAX_TOKEN_BODY, "device authorization response").await?;
        let parsed: DeviceAuthorizationResponse = serde_json::from_slice(&body).map_err(|_| {
            AuthError::new(
                AuthErrorKind::InvalidToken,
                "device authorization response was malformed",
            )
        })?;
        Ok(DeviceAuthorization {
            device_code: parsed.device_code,
            user_code: parsed.user_code,
            verification_uri: parsed.verification_uri,
            expires_in: parsed.expires_in,
            interval: parsed.interval.max(2),
        })
    }

    /// Polls the token endpoint once for an RFC 8628 device authorization.
    /// Returns `Ok(None)` while waiting for the user to approve in their browser,
    /// `Ok(Some(account))` once approved and stored, or `Err` if denied/expired.
    pub async fn poll_device_sign_in(
        &self,
        device: &DeviceAuthorization,
    ) -> Result<Option<Account>> {
        let discovery = self.discovery().await?;
        let token_url = discovery.endpoint(
            &discovery.token_endpoint,
            "invalid token endpoint in OIDC discovery",
        )?;
        let response = send(
            self.client()?.post(token_url).form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", CLIENT_ID),
                ("device_code", device.device_code.as_str()),
            ]),
            "device token poll failed",
        )
        .await?;

        if !response.status().is_success() {
            let status = response.status();
            let body = read_body(response, MAX_TOKEN_BODY, "device token error")
                .await
                .unwrap_or_default();
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) {
                if let Some(err_code) = v.get("error").and_then(serde_json::Value::as_str) {
                    match err_code {
                        "authorization_pending" | "slow_down" => return Ok(None),
                        "access_denied" => {
                            return Err(AuthError::new(
                                AuthErrorKind::AuthorizationDenied,
                                "sign-in request was cancelled in the browser",
                            ));
                        }
                        "expired_token" => {
                            return Err(AuthError::new(
                                AuthErrorKind::Timeout,
                                "device code expired — please run /login again",
                            ));
                        }
                        _ => {}
                    }
                }
            }
            return Err(AuthError::new(
                AuthErrorKind::Api,
                format!("device sign-in failed (HTTP {})", status.as_u16()),
            ));
        }

        let _operation = self.refresh_lock.lock().await;
        let token_response = token_response(response, false).await?;
        let id_token = token_response.id_token.as_deref().ok_or_else(|| {
            AuthError::new(
                AuthErrorKind::InvalidToken,
                "token response did not contain an ID token",
            )
        })?;
        let claims = validate_id_token(id_token, &discovery, &self.client()?).await?;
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

        write_refresh_token(&refresh_token).await?;
        if let Err(error) = write_account(&self.data_dir, &account).await {
            let _ = delete_refresh_token().await;
            self.clear_cache().await;
            return Err(error);
        }

        let mut cache = self.cache.lock().await;
        cache.access_token = Some(cached_token);
        cache.account = Some(account.clone());
        Ok(Some(account))
    }

    /// Starts an OIDC PKCE sign-in flow without requiring a local browser.
    /// Used by the CLI/TUI to support both local browser sign-in and headless
    /// SSH sessions (where the user opens the URL locally and pastes the
    /// redirected callback URL back into the terminal).
    pub async fn begin_sign_in(&self) -> Result<PendingSignIn> {
        let discovery = self.discovery().await?;
        let (verifier, challenge) = generate_pkce();
        let state = random_url_token();
        let nonce = random_url_token();
        let listener = TcpListener::bind(CALLBACK_ADDRESS).await.ok();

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

        Ok(PendingSignIn {
            authorization_url: authorization_url.to_string(),
            verifier,
            state,
            nonce,
            discovery,
            listener,
        })
    }

    /// Completes a `PendingSignIn` once an authorization `code` has been
    /// received either from the loopback listener or from a pasted callback URL.
    pub async fn complete_sign_in_with_code(
        &self,
        pending: PendingSignIn,
        code: String,
    ) -> Result<Account> {
        let _operation = self.refresh_lock.lock().await;
        self.finish_sign_in_locked(pending.discovery, &pending.verifier, &pending.nonce, &code)
            .await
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

        self.finish_sign_in_locked(discovery, &verifier, &nonce, &code)
            .await
    }

    async fn finish_sign_in_locked(
        &self,
        discovery: Discovery,
        verifier: &str,
        nonce: &str,
        code: &str,
    ) -> Result<Account> {
        let token_request = self.client()?.post(discovery.endpoint(
            &discovery.token_endpoint,
            "invalid token endpoint in OIDC discovery",
        )?);
        let response = send(
            token_request.form(&[
                ("grant_type", "authorization_code"),
                ("client_id", CLIENT_ID),
                ("redirect_uri", REDIRECT_URI),
                ("code", code),
                ("code_verifier", verifier),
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
        if claims.nonce.as_deref() != Some(nonce) {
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
        let _ = write_shared_access_token(&cached_token).await;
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
        let _ = delete_shared_access_token().await;
        let keyring_result = delete_refresh_token().await;
        let storage_result = remove_account(&self.data_dir).await;
        keyring_result?;
        storage_result
    }

    /// Returns a currently usable access token, refreshing it when necessary.
    /// Concurrent callers share one refresh operation.
    pub async fn access_token(&self) -> Result<String> {
        if let Some(api_key) = env_api_key() {
            return Ok(api_key);
        }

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
        if let Some(api_key) = env_api_key() {
            if api_key != rejected_token {
                return Ok(api_key);
            }
            return Err(AuthError::new(
                AuthErrorKind::Unauthorized,
                "AJELIX_API_KEY was rejected by Ajelix Cloud (HTTP 401)",
            ));
        }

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

    /// The tenant's callable models, read from the PLATFORM catalog.
    ///
    /// One call, not two. The platform catalog already carries everything a
    /// picker needs — `category` (Agentic / Audio / Retrieval / Vision / Image /
    /// Decision), the product display name, the enabled toggle, and the
    /// context/output ceilings — and it is the same source Cloud Chat reads, so
    /// both clients agree. The OpenAI-compatible gateway reports NONE of that:
    /// its `/v1/models` returns only id, created, owned_by and a window, which
    /// is why the desktop app had no categories to filter on.
    ///
    /// Falls back to the gateway when the catalog is unavailable. Grouping is a
    /// nicety; being able to send a message is not, so a catalog outage must
    /// degrade the pickers rather than break the app.
    pub async fn models_list(&self) -> Result<Vec<ModelSummary>> {
        if let Some(models) = self.official_models().await {
            if !models.is_empty() {
                return Ok(models);
            }
        }
        self.gateway_models_inner().await
    }

    /// Reads the tenant's billing status from the platform API. Returns None
    /// when unreachable or unauthenticated (fail-open so offline/local use is
    /// never blocked by a transient network blip).
    pub async fn billing_summary(&self) -> Option<BillingSummary> {
        let token = self.access_token().await.ok()?;
        let request = self.client().ok()?.get(BILLING_SUMMARY_URL).bearer_auth(&token);
        let response = send(request, "billing-summary request failed").await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = read_body(response, MAX_USERINFO_BODY, "billing-summary response failed")
            .await
            .ok()?;
        serde_json::from_slice::<BillingSummary>(&body).ok()
    }

    /// The platform catalog, or None when it cannot be read.
    async fn official_models(&self) -> Option<Vec<ModelSummary>> {
        let token = self.access_token().await.ok()?;
        // No X-Ajelix-Tenant-Id. The JWT already carries the tenant, and the
        // platform's TenantHeaderGuardMiddleware 403s whenever the header
        // disagrees with that claim — which made an entire account unable to run
        // anything while an account whose claim happened to match worked. The
        // desktop has no org switcher, so it could never legitimately differ.
        let request = self.client().ok()?.get(OFFICIAL_MODELS_URL).bearer_auth(&token);
        let response = send(request, "official-catalog request failed").await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = read_body(response, MAX_MODELS_BODY, "official-catalog response failed")
            .await
            .ok()?;
        let value: serde_json::Value = serde_json::from_slice(&body).ok()?;
        // Two shapes in the wild: a bare array (older API image) and the current
        // `{ cacheDiscountPercent, models: [...] }` wrapper. Consuming only one
        // silently produced zero rows and emptied the picker once already.
        let entries = match &value {
            serde_json::Value::Array(items) => items.clone(),
            serde_json::Value::Object(object) => object
                .get("models")
                .or_else(|| object.get("Models"))
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => return None,
        };
        let mut models = Vec::new();
        for entry in entries {
            let Some(object) = entry.as_object() else { continue };
            // A model the tenant switched off must not be selectable: the
            // gateway would still answer, but offering it contradicts the
            // console the user just used.
            if object.get("enabled").and_then(serde_json::Value::as_bool) == Some(false) {
                continue;
            }
            let text = |keys: [&str; 2]| {
                keys.iter()
                    .find_map(|key| object.get(*key).and_then(serde_json::Value::as_str))
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            };
            let Some(id) = text(["modelId", "id"]) else { continue };
            if models.iter().any(|model: &ModelSummary| model.id == id) {
                continue;
            }
            let number = |keys: [&str; 2]| {
                keys.iter().find_map(|key| {
                    let value = object.get(*key)?;
                    value
                        .as_u64()
                        .or_else(|| value.as_str().and_then(|t| t.trim().parse::<u64>().ok()))
                        .filter(|n| *n > 0)
                        .and_then(|n| usize::try_from(n).ok())
                })
            };
            models.push(ModelSummary {
                id,
                name: text(["displayName", "name"]),
                owned_by: None,
                created: None,
                // Null is normal (provider default) and the engine already
                // treats it that way, falling back to its own table.
                context_window: number(["defaultMaxContextTokens", "contextWindow"]),
                category: text(["category", "Category"]),
                max_output_tokens: number(["defaultMaxOutputTokens", "maxOutputTokens"]),
            });
        }
        Some(models)
    }

    /// The gateway's own model list, used only when the catalog is unreachable.
    async fn gateway_models_inner(&self) -> Result<Vec<ModelSummary>> {

        let mut token = self.access_token().await?;

        for attempt in 0..2 {
            // No tenant header: see `official_models`.
            let request = self.client()?.get(MODELS_URL).bearer_auth(&token);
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
        let access_token = self.access_token().await?;
        Ok(ProviderSettings {
            base_url: API_BASE_URL.to_owned(),
            model,
            access_token,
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
        // Serialize token refreshes across concurrent CLI and Desktop processes
        // sharing the same rolling refresh token on this machine.
        let _xproc_guard = acquire_cross_process_refresh_lock(&self.data_dir).await;

        // First check if another CLI/Desktop process already refreshed and stored
        // a still-usable access token. If so, reuse it with zero network call and
        // zero refresh-token rotation!
        if let Some(shared) = read_shared_access_token().await {
            if token_is_usable(shared.expires_at) {
                let value = shared.value.clone();
                self.cache.lock().await.access_token = Some(shared);
                return Ok(value);
            }
        }

        let discovery = self.discovery().await?;
        let endpoint = discovery.endpoint(
            &discovery.token_endpoint,
            "invalid token endpoint in OIDC discovery",
        )?;

        let mut refresh_token = read_refresh_token()
            .await?
            .ok_or_else(|| AuthError::new(AuthErrorKind::NotSignedIn, "not signed in"))?;

        for attempt in 0..2 {
            let response = send(
                self.client()?.post(endpoint.clone()).form(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", CLIENT_ID),
                    ("refresh_token", refresh_token.as_str()),
                ]),
                "access-token refresh failed",
            )
            .await?;

            match token_response(response, true).await {
                Ok(token_response) => {
                    let access_token = require_access_token(&token_response)?.to_owned();
                    let expires_at = token_expiry(token_response.expires_in)?;

                    // RFC 6749 permits omitting refresh_token when it is unchanged. Persist
                    // a supplied rotation before exposing the new access token to callers.
                    if let Some(rotated) = nonempty(token_response.refresh_token) {
                        if rotated != refresh_token {
                            write_refresh_token(&rotated).await?;
                        }
                    }

                    let cached = CachedAccessToken {
                        value: access_token.clone(),
                        expires_at,
                    };
                    let _ = write_shared_access_token(&cached).await;
                    self.cache.lock().await.access_token = Some(cached);
                    return Ok(access_token);
                }
                Err(error) if error.kind() == AuthErrorKind::RefreshRevoked => {
                    // Before wiping local credentials, check whether another process
                    // rotated the refresh token (or wrote a fresh access token) while
                    // we were in flight.
                    if attempt == 0 {
                        if let Some(shared) = read_shared_access_token().await {
                            if token_is_usable(shared.expires_at) {
                                let value = shared.value.clone();
                                self.cache.lock().await.access_token = Some(shared);
                                return Ok(value);
                            }
                        }
                        if let Ok(Some(latest)) = read_refresh_token().await {
                            if latest != refresh_token {
                                refresh_token = latest;
                                continue;
                            }
                        }
                    }
                    self.clear_cache().await;
                    // Only delete the stored token if it is still the revoked one.
                    if read_refresh_token().await.ok().flatten().as_deref()
                        == Some(refresh_token.as_str())
                    {
                        let _ = delete_shared_access_token().await;
                        let _ = delete_refresh_token().await;
                        let _ = remove_account(&self.data_dir).await;
                    }
                    return Err(error);
                }
                Err(error) => return Err(error),
            }
        }

        Err(AuthError::new(
            AuthErrorKind::RefreshRevoked,
            "sign-in expired or was revoked; sign in again",
        ))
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
    #[serde(default)]
    device_authorization_endpoint: Option<String>,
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
            "You're signed in! You can close this tab and return to AjelixCode.",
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
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>AjelixCode Sign-in</title></head><body><p>{text}</p></body></html>"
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

struct CrossProcessRefreshLock {
    path: PathBuf,
}

impl Drop for CrossProcessRefreshLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Best-effort cross-process lockfile so concurrent CLI and Desktop instances
/// serialize rolling refresh-token exchanges instead of revoking each other.
async fn acquire_cross_process_refresh_lock(data_dir: &Path) -> Option<CrossProcessRefreshLock> {
    const LOCK_FILE: &str = "auth-refresh.lock";
    const STALE_AFTER: Duration = Duration::from_secs(20);
    const MAX_WAIT: Duration = Duration::from_secs(12);

    let lock_path = data_dir.join(LOCK_FILE);
    let _ = std::fs::create_dir_all(data_dir);
    let deadline = Instant::now() + MAX_WAIT;

    loop {
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let _ = std::io::Write::write_all(
                    &mut file,
                    format!("{}\n", std::process::id()).as_bytes(),
                );
                return Some(CrossProcessRefreshLock { path: lock_path });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Ok(meta) = std::fs::metadata(&lock_path) {
                    if let Ok(modified) = meta.modified() {
                        if modified.elapsed().unwrap_or_default() >= STALE_AFTER {
                            let _ = std::fs::remove_file(&lock_path);
                            continue;
                        }
                    }
                }
                if Instant::now() >= deadline {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            Err(_) => return None,
        }
    }
}

async fn read_shared_access_token() -> Option<CachedAccessToken> {
    let raw = task::spawn_blocking(|| {
        crate::secrets::KeyringSecrets
            .get_optional(KEYRING_ACCESS_USER)
            .ok()
            .flatten()
    })
    .await
    .ok()??;
    let (exp_str, token) = raw.split_once(':')?;
    let exp_secs: u64 = exp_str.parse().ok()?;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let remaining = exp_secs.checked_sub(now_secs)?;
    let value = nonempty(Some(token.to_owned()))?;
    Some(CachedAccessToken {
        value,
        expires_at: Instant::now() + Duration::from_secs(remaining),
    })
}

async fn write_shared_access_token(cached: &CachedAccessToken) -> Result<()> {
    let remaining = cached
        .expires_at
        .saturating_duration_since(Instant::now())
        .as_secs();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let exp_secs = now_secs.saturating_add(remaining);
    let payload = format!("{exp_secs}:{}", cached.value);
    task::spawn_blocking(move || {
        use crate::secrets::SecretStore;
        let _ = crate::secrets::KeyringSecrets.set(KEYRING_ACCESS_USER, &payload);
    })
    .await
    .map_err(|_| AuthError::new(AuthErrorKind::Keyring, "credential task failed"))?;
    Ok(())
}

async fn delete_shared_access_token() -> Result<()> {
    let _ = task::spawn_blocking(|| {
        use crate::secrets::SecretStore;
        let _ = crate::secrets::KeyringSecrets.delete(KEYRING_ACCESS_USER);
    })
    .await;
    Ok(())
}

async fn read_refresh_token() -> Result<Option<String>> {
    task::spawn_blocking(|| {
        crate::secrets::KeyringSecrets
            .get_optional(KEYRING_REFRESH_USER)
            .map(|opt| nonempty(opt))
            .map_err(|_| {
                AuthError::new(
                    AuthErrorKind::Keyring,
                    "cannot read the Ajelix credential from the OS credential store",
                )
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

async fn write_refresh_token(refresh_token: &str) -> Result<()> {
    let refresh_token = refresh_token.to_owned();
    task::spawn_blocking(move || {
        use crate::secrets::SecretStore;
        crate::secrets::KeyringSecrets
            .set(KEYRING_REFRESH_USER, &refresh_token)
            .map_err(|_| {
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
        use crate::secrets::SecretStore;
        crate::secrets::KeyringSecrets
            .delete(KEYRING_REFRESH_USER)
            .map_err(|_| {
                AuthError::new(
                    AuthErrorKind::Keyring,
                    "cannot remove the Ajelix credential from the OS credential store",
                )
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
        // OpenAI-compatible gateways spell this differently; take the first
        // that parses. A number is a number whether it arrives as an int or a
        // numeric string.
        let context_window = [
            "context_window",
            "contextWindow",
            "context_length",
            "contextLength",
            "max_context_tokens",
            "maxContextTokens",
            "max_model_len",
            "maxModelLen",
        ]
        .iter()
        .find_map(|key| {
            let value = object.get(*key)?;
            value
                .as_u64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse::<u64>().ok()))
                .filter(|size| *size > 0)
                .and_then(|size| usize::try_from(size).ok())
        });
        // Present only on the platform catalog; harmless when the gateway
        // omits it (the join in `models_list` fills it in).
        let category = ["category", "Category"]
            .iter()
            .find_map(|key| object.get(*key).and_then(serde_json::Value::as_str))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        models.push(ModelSummary {
            id: id.to_owned(),
            name,
            owned_by,
            created,
            context_window,
            category,
            // The gateway reports no reply ceiling; the platform catalog does.
            max_output_tokens: None,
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

    /// The tenant header must never come back.
    ///
    /// It cost an entire account the ability to run anything: the platform
    /// rejects `X-Ajelix-Tenant-Id` when it disagrees with the token's org claim
    /// (TenantHeaderGuardMiddleware -> 403), and the desktop sent it on every
    /// call even though it has no org switcher. An account whose claim happened
    /// to match worked, which made it look like a per-user bug rather than a
    /// request-shape bug. This test fails the moment the header is reintroduced.
    #[test]
    fn provider_settings_carry_no_tenant_header() {
        // Assert on the TYPE, not on the file text: a source scan matches its own
        // doc comment and fails on the explanation rather than on a regression.
        let settings = ProviderSettings {
            base_url: "http://x".into(),
            model: "m".into(),
            access_token: "t".into(),
        };
        // Compile-time truth: there is no tenant to send. If a `tenant_id` field
        // is ever added back, this test stops compiling — which is the signal.
        let ProviderSettings { base_url: _, model: _, access_token: _ } = settings;
    }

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

    #[test]
    fn env_api_key_trims_and_rejects_blank_or_control_values() {
        assert_eq!(
            env_api_key_from(Some("  ajx_live_test_key_123  ")).as_deref(),
            Some("ajx_live_test_key_123")
        );
        assert_eq!(env_api_key_from(None), None);
        assert_eq!(env_api_key_from(Some("   ")), None);
        assert_eq!(env_api_key_from(Some("ajx_bad\nheader")), None);
    }
}
