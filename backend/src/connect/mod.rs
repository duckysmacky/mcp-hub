//! OAuth connections to remote servers, with the hub as the client (REMOTE.md). A user logs in
//! at the service once, and the hub keeps the tokens encrypted under that user's key.

mod client;
mod discovery;

use base64::Engine;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::{Duration, OffsetDateTime};
use url::Url;
use zeroize::Zeroizing;

use crate::{
    app_state::AppState,
    audit,
    catalog::{RemoteAuth, RemoteServer},
    config::{PublicUrl, host_is_loopback},
    crypto::{self, Dek, SealedKind, Token},
    db::{self, connections::Connection},
    error::ApiError,
    net_guard::NetGuardError,
};
use client::{ClientCredentials, IssuedTokens, TokenError};

pub const CALLBACK_PATH: &str = "/oauth/callback";
/// An access token this close to expiring is refreshed before it's used.
const REFRESH_MARGIN: Duration = Duration::seconds(60);

/// Why a login couldn't be started or finished. The messages are the hub's own and go to the
/// user: text from the service never does.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("the server or its login service can't be reached")]
    Unreachable,
    #[error("the server or its login service can't be used: {0}")]
    Blocked(#[from] NetGuardError),
    #[error("this server doesn't offer a login the hub can use")]
    NoLoginService,
    #[error("this server's login service doesn't support PKCE, which the hub requires")]
    NoPkce,
    #[error("this server doesn't let apps register themselves; use an access token instead")]
    NoRegistration,
    #[error("the login service refused the hub")]
    Refused,
    #[error("the login service doesn't accept this hub's address; use an access token instead")]
    AddressRefused,
    #[error(transparent)]
    Internal(#[from] ApiError),
}

impl From<ConnectError> for ApiError {
    fn from(error: ConnectError) -> Self {
        match error {
            ConnectError::Internal(error) => error,
            other => ApiError::BadRequest(other.to_string()),
        }
    }
}

impl From<crypto::CryptoError> for ConnectError {
    fn from(error: crypto::CryptoError) -> Self {
        Self::Internal(error.into())
    }
}

/// What has to be remembered between Connect and the callback.
#[derive(Deserialize, Serialize)]
struct SealedAttempt {
    verifier: Zeroizing<String>,
    client: ClientCredentials,
    token_endpoint: Url,
    resource: String,
    /// The service promised to name itself in the callback (RFC 9207).
    needs_issuer: bool,
}

#[derive(Deserialize, Serialize)]
struct SealedConnection {
    access_token: Zeroizing<String>,
    refresh_token: Option<Zeroizing<String>>,
    client: ClientCredentials,
    token_endpoint: Url,
    resource: String,
}

fn seal<T: Serialize>(
    dek: &Dek,
    kind: SealedKind,
    row_id: i64,
    user_id: i64,
    value: &T,
) -> Result<Vec<u8>, crypto::CryptoError> {
    let text = Zeroizing::new(serde_json::to_vec(value).map_err(|_| crypto::CryptoError::Encrypt)?);
    crypto::seal_row(dek, kind, row_id, user_id, &text)
}

fn open<T: for<'de> Deserialize<'de>>(
    dek: &Dek,
    kind: SealedKind,
    row_id: i64,
    user_id: i64,
    sealed: &[u8],
) -> Result<T, crypto::CryptoError> {
    let text = crypto::open_row(dek, kind, row_id, user_id, sealed)?;
    // The error could quote what it failed to parse.
    serde_json::from_slice(&text).map_err(|_| crypto::CryptoError::Decrypt)
}

fn redirect_uri(public_url: &PublicUrl) -> String {
    format!("{}{CALLBACK_PATH}", public_url.as_str())
}

/// How a server wants its users to authenticate, as far as the hub can tell from outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetectedAuth {
    Oauth,
    Token,
    None,
}

pub async fn detect_auth(
    state: &AppState,
    server: &RemoteServer,
) -> Result<Option<DetectedAuth>, ConnectError> {
    let probe = discovery::probe(&state.outbound, server).await?;
    if probe.status.is_success() {
        return Ok(Some(DetectedAuth::None));
    }
    if probe.status != StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    let service = discovery::discover(&state.outbound, server, &probe).await;
    let can_register = service.is_ok_and(|service| service.registration_endpoint.is_some());
    Ok(Some(if can_register {
        DetectedAuth::Oauth
    } else {
        DetectedAuth::Token
    }))
}

/// Starts a login and returns the address to send the user's browser to. An existing
/// connection stays in place until the new one succeeds.
pub async fn begin(
    state: &AppState,
    user_id: i64,
    profile_id: i64,
    server: &RemoteServer,
    dek: &Dek,
) -> Result<Url, ConnectError> {
    let probe = discovery::probe(&state.outbound, server).await?;
    let service = discovery::discover(&state.outbound, server, &probe).await?;
    let public_url = &state.config.public_url;
    let redirect_uri = redirect_uri(public_url);
    let is_loopback = Url::parse(public_url.as_str()).is_ok_and(|url| host_is_loopback(&url));
    let client = client::register(
        &state.outbound,
        server.trusted_url(),
        &service,
        &redirect_uri,
        is_loopback,
    )
    .await?;

    let login_state = Token::generate();
    let verifier = Token::generate().encode("");
    let authorize_url = client::authorize_url(
        &service,
        &client,
        &redirect_uri,
        &login_state.encode(""),
        &crypto::pkce_challenge(&verifier),
    );
    let attempt = SealedAttempt {
        verifier,
        client,
        token_endpoint: service.token_endpoint,
        resource: service.resource,
        needs_issuer: service.names_itself,
    };
    db::connections::create_attempt(
        &state.pool,
        db::connections::NewAttempt {
            state_hash: &login_state.hash(),
            user_id,
            profile_id,
            server_url: server.url.as_str(),
            issuer: &service.issuer,
        },
        |id| seal(dek, SealedKind::ConnectionAttempt, id, user_id, &attempt),
    )
    .await?;
    Ok(authorize_url)
}

/// The query the login service sends the browser back with.
#[derive(Deserialize)]
pub struct Callback {
    pub state: Option<String>,
    pub code: Option<Zeroizing<String>>,
    pub iss: Option<String>,
    pub error: Option<String>,
}

pub enum Finished {
    Connected {
        instance_id: i64,
    },
    /// The user said no at the service.
    Denied {
        instance_id: i64,
    },
    Failed {
        instance_id: i64,
    },
    /// No such login in progress for this user: too late, used twice, or not theirs.
    Unknown,
}

pub async fn finish(
    state: &AppState,
    user_id: i64,
    is_admin: bool,
    dek: &Dek,
    callback: Callback,
) -> Result<Finished, ApiError> {
    let login_state = callback.state.as_deref();
    let Some(login_state) = login_state.and_then(|text| Token::parse("", text)) else {
        return Ok(Finished::Unknown);
    };
    let attempt = db::connections::take_attempt(&state.pool, &login_state.hash(), user_id).await?;
    let Some(attempt) = attempt else {
        return Ok(Finished::Unknown);
    };
    let instance_id = attempt.instance_id;
    let failed = Finished::Failed { instance_id };
    let details: SealedAttempt = open(
        dek,
        SealedKind::ConnectionAttempt,
        attempt.id,
        user_id,
        &attempt.sealed,
    )?;

    // Checked before anything else is believed: another service may be answering (RFC 9207).
    let issuer_is_right = match &callback.iss {
        Some(issuer) => *issuer == attempt.issuer,
        None => !details.needs_issuer,
    };
    if !issuer_is_right {
        tracing::warn!(instance_id, "a login came back from the wrong service");
        return Ok(failed);
    }
    if let Some(error) = &callback.error {
        return Ok(if error == "access_denied" {
            Finished::Denied { instance_id }
        } else {
            failed
        });
    }
    let Some(code) = callback.code else {
        return Ok(failed);
    };

    // The server may have changed since, and these tokens are only for the old one.
    let Some(instance) = db::instances::get(&state.pool, user_id, instance_id).await? else {
        return Ok(Finished::Unknown);
    };
    let template = state.template_for(&instance, is_admin);
    let Some(server) = template
        .as_ref()
        .and_then(|template| template.remote())
        .filter(|server| {
            server.auth == RemoteAuth::Oauth && server.url.as_str() == attempt.server_url
        })
    else {
        return Ok(failed);
    };

    let issued = client::exchange_code(
        &state.outbound,
        server.trusted_url(),
        &details.token_endpoint,
        &details.client,
        &details.resource,
        &code,
        &details.verifier,
        &redirect_uri(&state.config.public_url),
    )
    .await;
    let Ok(issued) = issued else {
        return Ok(failed);
    };

    let expires_at = issued.expires_at();
    let connection = SealedConnection {
        access_token: issued.access_token,
        refresh_token: issued.refresh_token,
        client: details.client,
        token_endpoint: details.token_endpoint,
        resource: details.resource,
    };
    db::connections::store(
        &state.pool,
        attempt.profile_id,
        &attempt.server_url,
        &attempt.issuer,
        expires_at,
        |id| seal(dek, SealedKind::Connection, id, user_id, &connection),
    )
    .await?;
    // Sessions and streams of the old login must not go on.
    state.supervisor.stop_instance(instance_id);
    audit::record(
        &state.pool,
        Some(user_id),
        Some(instance_id),
        "connected",
        Some(json!({ "issuer": attempt.issuer, "profile_id": attempt.profile_id })),
    )
    .await;
    Ok(Finished::Connected { instance_id })
}

/// Why there's no access token to use.
#[derive(Debug, thiserror::Error)]
pub enum TokenUnavailable {
    #[error("not connected")]
    NotConnected,
    #[error("the connection expired")]
    Expired,
    #[error("the login service can't be reached")]
    Temporary,
    #[error(transparent)]
    Internal(#[from] ApiError),
}

impl From<sqlx::Error> for TokenUnavailable {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<crypto::CryptoError> for TokenUnavailable {
    fn from(error: crypto::CryptoError) -> Self {
        Self::Internal(error.into())
    }
}

/// Which connection a request needs a token of.
#[derive(Clone)]
pub struct TokenRequest {
    pub user_id: i64,
    pub instance_id: i64,
    pub profile_id: i64,
    pub server: RemoteServer,
    /// The token the server just refused, which must not be handed out again.
    pub refused: Option<Zeroizing<String>>,
}

/// Returns an access token, refreshing it first if it's about to expire or was refused.
pub async fn access_token(
    state: &AppState,
    dek: Dek,
    request: TokenRequest,
) -> Result<Zeroizing<String>, TokenUnavailable> {
    let (row, connection) = load(state, &dek, &request).await?;
    if is_usable(&row, &connection, &request) {
        return Ok(connection.access_token);
    }
    // Its own task, as the old refresh token may be dead once the service has answered: a
    // client that hangs up now must not lose the new one.
    let state = state.clone();
    tokio::spawn(async move { refresh(&state, &dek, &request).await })
        .await
        .map_err(|error| TokenUnavailable::Internal(error.into()))?
}

async fn load(
    state: &AppState,
    dek: &Dek,
    request: &TokenRequest,
) -> Result<(Connection, SealedConnection), TokenUnavailable> {
    let row = db::connections::get(&state.pool, request.profile_id)
        .await?
        .ok_or(TokenUnavailable::NotConnected)?;
    // The operator changed the server's address, or a refresh already failed.
    if row.reconnect_required || row.server_url != request.server.url.as_str() {
        return Err(TokenUnavailable::Expired);
    }
    let connection = open(
        dek,
        SealedKind::Connection,
        row.id,
        request.user_id,
        &row.sealed,
    )?;
    Ok((row, connection))
}

fn is_usable(row: &Connection, connection: &SealedConnection, request: &TokenRequest) -> bool {
    match &request.refused {
        // Another request may have refreshed it already.
        Some(refused) => connection.access_token != *refused,
        // Without a refresh token there's nothing better to try.
        None => connection.refresh_token.is_none() || !expires_within(row, REFRESH_MARGIN),
    }
}

fn expires_within(row: &Connection, margin: Duration) -> bool {
    row.expires_at
        .is_some_and(|expires_at| expires_at <= OffsetDateTime::now_utc() + margin)
}

async fn refresh(
    state: &AppState,
    dek: &Dek,
    request: &TokenRequest,
) -> Result<Zeroizing<String>, TokenUnavailable> {
    // Many services end a connection when a refresh token is used twice.
    let _guard = state.connection_lock(request.profile_id).lock().await;
    let (row, mut connection) = load(state, dek, request).await?;
    if is_usable(&row, &connection, request) {
        return Ok(connection.access_token);
    }

    let refreshed = match &connection.refresh_token {
        Some(refresh_token) => {
            client::refresh(
                &state.outbound,
                request.server.trusted_url(),
                &connection.token_endpoint,
                &connection.client,
                &connection.resource,
                refresh_token,
            )
            .await
        }
        None => Err(TokenError::Rejected),
    };
    let issued: IssuedTokens = match refreshed {
        Ok(issued) => issued,
        Err(TokenError::Temporary) => {
            let still_valid = request.refused.is_none() && !expires_within(&row, Duration::ZERO);
            return if still_valid {
                Ok(connection.access_token)
            } else {
                Err(TokenUnavailable::Temporary)
            };
        }
        Err(TokenError::Rejected) => {
            if db::connections::flag_expired(&state.pool, request.profile_id, row.id).await? {
                audit::record(
                    &state.pool,
                    Some(request.user_id),
                    Some(request.instance_id),
                    "connection_expired",
                    Some(json!({ "profile_id": request.profile_id })),
                )
                .await;
            }
            return Err(TokenUnavailable::Expired);
        }
    };

    let expires_at = issued.expires_at();
    connection.access_token = issued.access_token;
    if issued.refresh_token.is_some() {
        connection.refresh_token = issued.refresh_token;
    }
    let sealed = seal(
        dek,
        SealedKind::Connection,
        row.id,
        request.user_id,
        &connection,
    )?;
    if !db::connections::update_tokens(&state.pool, row.id, &sealed, expires_at).await? {
        // Reconnected or disconnected meanwhile, so these tokens are of the old login.
        return Err(TokenUnavailable::Temporary);
    }
    Ok(connection.access_token)
}

/// Encodes one part of HTTP Basic credentials (RFC 6749 section 2.3.1).
fn form_encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

fn basic_credentials(id: &str, secret: &str) -> Zeroizing<String> {
    let pair = Zeroizing::new(format!("{}:{}", form_encoded(id), form_encoded(secret)));
    let encoded = base64::engine::general_purpose::STANDARD.encode(pair.as_bytes());
    Zeroizing::new(format!("Basic {encoded}"))
}
