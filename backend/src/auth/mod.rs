//! Accounts: sign-up, password login, web sessions (SECRETS.md lifecycles).

use axum::{
    Json, RequestPartsExt, Router,
    extract::{FromRequestParts, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use tokio::task::spawn_blocking;
use zeroize::Zeroizing;

use crate::{
    app_state::AppState,
    audit,
    config::{AdminSettings, Settings, SignupMode},
    crypto::{self, Dek, INVITE_CODE_PREFIX, KdfParams, Kek, Token, WrapKind},
    db,
    error::ApiError,
};

const SESSION_COOKIE: &str = "mcphub_session";
const MAX_USERNAME_CHARS: usize = 64;
const MIN_PASSWORD_CHARS: usize = 8;
// Bounds the work Argon2 does on attacker-supplied input.
const MAX_PASSWORD_BYTES: usize = 1024;

pub fn routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/config", get(config))
        .route(
            "/signup",
            state.limited("signup", |limits| limits.signup, post(signup)),
        )
        .route(
            "/login",
            state.limited("login", |limits| limits.login, post(login)),
        )
        .route("/logout", post(logout))
        .route(
            "/password",
            state.limited(
                "password_change",
                |limits| limits.password_change,
                post(change_password),
            ),
        )
        .route("/me", get(me))
}

/// The logged-in user behind a request. Rejects with 401 when there's no valid session.
pub struct CurrentSession {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub is_admin: bool,
    wrapped_dek: Vec<u8>,
    token: Token,
}

impl CurrentSession {
    /// Unwraps the DEK for the moment it's needed. Drop it straight after.
    pub fn dek(&self) -> Result<Dek, ApiError> {
        let kek = self.token.kek(WrapKind::WebSession)?;
        Ok(crypto::unwrap_dek(
            &kek,
            &self.wrapped_dek,
            WrapKind::WebSession,
            self.id,
            self.user_id,
        )?)
    }
}

impl FromRequestParts<AppState> for CurrentSession {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let headers: HeaderMap = parts.extract().await.unwrap_or_default();
        let token = session_cookie(&headers)
            .and_then(|value| Token::parse("", value))
            .ok_or(ApiError::Unauthorized)?;
        let ttl = state.settings().sessions.web_session_ttl_secs;
        let session = db::web_sessions::find_active(&state.pool, &token.hash(), ttl)
            .await?
            .ok_or(ApiError::Unauthorized)?;
        Ok(Self {
            id: session.id,
            user_id: session.user_id,
            username: session.username,
            is_admin: session.is_admin,
            wrapped_dek: session.wrapped_dek,
            token,
        })
    }
}

/// A logged-in admin user. Rejects unauthenticated requests with 401 and non-admins with 403.
pub struct AdminSession(pub CurrentSession);

impl AdminSession {
    pub fn require(&self, allowed: bool, message: &'static str) -> Result<(), ApiError> {
        if allowed {
            Ok(())
        } else {
            Err(ApiError::Forbidden(message))
        }
    }
}

impl FromRequestParts<AppState> for AdminSession {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let session = CurrentSession::from_request_parts(parts, state).await?;
        if !session.is_admin {
            return Err(ApiError::Forbidden("admin access is required"));
        }
        Ok(Self(session))
    }
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .find_map(|pair| pair.trim().strip_prefix(SESSION_COOKIE)?.strip_prefix('='))
}

#[derive(Serialize)]
struct AuthConfig {
    signup: SignupMode,
    needs_setup: bool,
}

async fn config(State(state): State<AppState>) -> Result<Json<AuthConfig>, ApiError> {
    let settings = state.settings();
    let needs_setup = settings.admin.first_user_setup && db::users::is_empty(&state.pool).await?;
    Ok(Json(AuthConfig {
        signup: settings.server.signup,
        needs_setup,
    }))
}

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: Zeroizing<String>,
}

#[derive(Deserialize)]
struct SignupRequest {
    username: String,
    password: Zeroizing<String>,
    invite_code: Option<Zeroizing<String>>,
}

#[derive(Clone, Copy, Serialize)]
pub struct AdminCapabilities {
    pub allow_custom_servers: bool,
    pub manage_users: bool,
    pub manage_admins: bool,
    pub manage_config: bool,
    pub manage_catalog: bool,
}

impl AdminCapabilities {
    pub fn for_user(is_admin: bool, admin: &AdminSettings) -> Self {
        if !is_admin {
            return Self {
                allow_custom_servers: false,
                manage_users: false,
                manage_admins: false,
                manage_config: false,
                manage_catalog: false,
            };
        }
        Self {
            allow_custom_servers: admin.allow_custom_servers,
            manage_users: admin.manage_users,
            manage_admins: admin.manage_admins,
            manage_config: admin.manage_config,
            manage_catalog: admin.manage_catalog,
        }
    }
}

#[derive(Serialize)]
struct UserResponse {
    id: i64,
    username: String,
    is_admin: bool,
    admin_capabilities: AdminCapabilities,
}

impl UserResponse {
    fn from_user(id: i64, username: String, is_admin: bool, settings: &Settings) -> Self {
        Self {
            id,
            username,
            is_admin,
            admin_capabilities: AdminCapabilities::for_user(is_admin, &settings.admin),
        }
    }
}

fn validate_new_credentials(username: &str, password: &str) -> Result<(), ApiError> {
    let username_is_valid = (1..=MAX_USERNAME_CHARS).contains(&username.chars().count())
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if !username_is_valid {
        return Err(ApiError::BadRequest(format!(
            "username must be 1-{MAX_USERNAME_CHARS} letters, digits, or - _ ."
        )));
    }
    validate_new_password(password)
}

fn validate_new_password(password: &str) -> Result<(), ApiError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(ApiError::BadRequest(format!(
            "password must be at least {MIN_PASSWORD_CHARS} characters"
        )));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::BadRequest("password is too long".to_owned()));
    }
    Ok(())
}

struct SignupAuthorization {
    invite_hash: Option<Vec<u8>>,
    first_user_setup: bool,
    require_first_user: bool,
}

/// Checks that the request may create an account. Returns the invite to claim, if any,
/// and whether this request is relying on empty-DB initial admin setup.
async fn check_signup_allowed(
    state: &AppState,
    settings: &Settings,
    invite_code: Option<&str>,
) -> Result<SignupAuthorization, ApiError> {
    let first_user_setup = settings.admin.first_user_setup;
    let is_empty = first_user_setup && db::users::is_empty(&state.pool).await?;
    if is_empty {
        return Ok(SignupAuthorization {
            invite_hash: None,
            first_user_setup: true,
            require_first_user: settings.server.signup != SignupMode::Enabled,
        });
    }
    match settings.server.signup {
        SignupMode::Enabled => Ok(SignupAuthorization {
            invite_hash: None,
            first_user_setup,
            require_first_user: false,
        }),
        SignupMode::Disabled => Err(ApiError::Forbidden("sign-up is disabled")),
        SignupMode::InviteOnly => {
            let hash = invite_code
                .and_then(|code| Token::parse(INVITE_CODE_PREFIX, code))
                .map(|code| code.hash())
                .ok_or(ApiError::Forbidden(db::users::INVALID_INVITE))?;
            if !db::invites::is_usable(&state.pool, &hash).await? {
                return Err(ApiError::Forbidden(db::users::INVALID_INVITE));
            }
            Ok(SignupAuthorization {
                invite_hash: Some(hash),
                first_user_setup: false,
                require_first_user: false,
            })
        }
    }
}

async fn signup(
    State(state): State<AppState>,
    Json(credentials): Json<SignupRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let settings = state.settings();
    let invite_code = credentials.invite_code.as_ref().map(|code| code.as_str());
    let auth = check_signup_allowed(&state, &settings, invite_code).await?;
    validate_new_credentials(&credentials.username, &credentials.password)?;

    let params = settings.password_kdf.params();
    let kek_salt = crypto::generate_salt();
    let hash_slot = state.password_hash_slot().await;
    let (password_hash, kek) =
        hash_new_password(credentials.password, kek_salt.clone(), params).await?;
    drop(hash_slot);

    let dek = Dek::generate();
    let created = db::users::create(
        &state.pool,
        db::users::NewUser {
            username: &credentials.username,
            password_hash: &password_hash,
            kek_salt: &kek_salt,
            kek_params: params,
            invite_hash: auth.invite_hash.as_deref(),
            first_user_setup: auth.first_user_setup,
            require_first_user: auth.require_first_user,
        },
        |user_id| crypto::wrap_dek(&kek, &dek, WrapKind::Password, user_id, user_id),
    )
    .await?;

    audit::record(&state.pool, Some(created.id), None, "signup", None).await;
    let user = UserResponse::from_user(
        created.id,
        credentials.username,
        created.is_admin,
        &settings,
    );
    Ok((StatusCode::CREATED, Json(user)))
}

async fn login(
    State(state): State<AppState>,
    Json(credentials): Json<Credentials>,
) -> Result<impl IntoResponse, ApiError> {
    if credentials.password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::InvalidCredentials);
    }
    let settings = state.settings();
    state.rate_limiter.check(
        "login_username",
        &credentials.username.to_lowercase(),
        settings.rate_limits.login_per_username,
    )?;
    let _hash_slot = state.password_hash_slot().await;
    let Some(user) = db::users::find_by_username(&state.pool, &credentials.username).await? else {
        // Spend the same time as a real check, so usernames can't be probed by timing.
        let params = settings.password_kdf.params();
        spawn_blocking(move || crypto::hash_password(&credentials.password, params)).await??;
        // No username in the detail: people type their password there by mistake.
        audit::record(&state.pool, None, None, "login_failed", None).await;
        return Err(ApiError::InvalidCredentials);
    };

    let unwrapped = unwrap_with_password(
        credentials.password,
        user.password_hash,
        user.kek_salt,
        user.kek_params.0,
        user.wrapped_dek,
        user.id,
    )
    .await;
    if matches!(unwrapped, Err(ApiError::InvalidCredentials)) {
        audit::record(&state.pool, Some(user.id), None, "login_failed", None).await;
    }
    let dek = unwrapped?;
    // Checked after the password, so this can't tell anyone that the account exists.
    if user.is_disabled {
        audit::record(&state.pool, Some(user.id), None, "login_failed", None).await;
        return Err(ApiError::InvalidCredentials);
    }

    let token = Token::generate();
    let session_kek = token.kek(WrapKind::WebSession)?;
    let ttl = settings.sessions.web_session_ttl_secs;
    db::web_sessions::create(&state.pool, user.id, &token.hash(), ttl, |session_id| {
        crypto::wrap_dek(
            &session_kek,
            &dek,
            WrapKind::WebSession,
            session_id,
            user.id,
        )
    })
    .await?;

    audit::record(&state.pool, Some(user.id), None, "login", None).await;
    let cookie = session_cookie_header(&state, &token.encode(""), ttl);
    let body = UserResponse::from_user(user.id, user.username, user.is_admin, &settings);
    Ok(([(header::SET_COOKIE, cookie)], Json(body)))
}

/// The verification hash and the KEK of a new password.
pub async fn hash_new_password(
    password: Zeroizing<String>,
    salt: Vec<u8>,
    params: KdfParams,
) -> Result<(String, Kek), ApiError> {
    let hashed = spawn_blocking(move || {
        Ok::<_, crypto::CryptoError>((
            crypto::hash_password(&password, params)?,
            crypto::derive_password_kek(&password, &salt, params)?,
        ))
    })
    .await??;
    Ok(hashed)
}

async fn unwrap_with_password(
    password: Zeroizing<String>,
    password_hash: String,
    kek_salt: Vec<u8>,
    kek_params: KdfParams,
    wrapped_dek: Vec<u8>,
    user_id: i64,
) -> Result<Dek, ApiError> {
    spawn_blocking(move || {
        if !crypto::verify_password(&password, &password_hash) {
            return Err(ApiError::InvalidCredentials);
        }
        let kek = crypto::derive_password_kek(&password, &kek_salt, kek_params)?;
        Ok(crypto::unwrap_dek(
            &kek,
            &wrapped_dek,
            WrapKind::Password,
            user_id,
            user_id,
        )?)
    })
    .await?
}

#[derive(Deserialize)]
struct ChangePassword {
    current_password: Zeroizing<String>,
    new_password: Zeroizing<String>,
}

/// Re-wraps the DEK under the new password. Nothing else that wraps it has to change.
async fn change_password(
    State(state): State<AppState>,
    session: CurrentSession,
    Json(request): Json<ChangePassword>,
) -> Result<StatusCode, ApiError> {
    // Not 401: the session is fine, and clients treat 401 as being logged out.
    let wrong_password = || ApiError::BadRequest("the current password is wrong".to_owned());
    validate_new_password(&request.new_password)?;
    if request.current_password.len() > MAX_PASSWORD_BYTES {
        return Err(wrong_password());
    }
    let user = db::users::find_by_id(&state.pool, session.user_id)
        .await?
        .ok_or(ApiError::Unauthorized)?;
    let _hash_slot = state.password_hash_slot().await;
    let dek = match unwrap_with_password(
        request.current_password,
        user.password_hash,
        user.kek_salt,
        user.kek_params.0,
        user.wrapped_dek,
        user.id,
    )
    .await
    {
        Ok(dek) => dek,
        Err(ApiError::InvalidCredentials) => return Err(wrong_password()),
        Err(error) => return Err(error),
    };

    let params = state.settings().password_kdf.params();
    let kek_salt = crypto::generate_salt();
    let (password_hash, kek) =
        hash_new_password(request.new_password, kek_salt.clone(), params).await?;
    let wrapped_dek = crypto::wrap_dek(&kek, &dek, WrapKind::Password, user.id, user.id)?;
    db::users::change_password(
        &state.pool,
        user.id,
        session.id,
        db::users::NewPassword {
            password_hash: &password_hash,
            kek_salt: &kek_salt,
            kek_params: params,
            wrapped_dek: &wrapped_dek,
        },
    )
    .await?;
    audit::record(&state.pool, Some(user.id), None, "password_changed", None).await;
    Ok(StatusCode::NO_CONTENT)
}

fn session_cookie_header(state: &AppState, value: &str, max_age_secs: u64) -> String {
    let secure = if state.config.public_url.is_https() {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{SESSION_COOKIE}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age_secs}{secure}"
    )
}

async fn logout(
    State(state): State<AppState>,
    session: CurrentSession,
) -> Result<impl IntoResponse, ApiError> {
    db::web_sessions::delete(&state.pool, session.id).await?;
    audit::record(&state.pool, Some(session.user_id), None, "logout", None).await;
    let cookie = session_cookie_header(&state, "", 0);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]))
}

async fn me(State(state): State<AppState>, session: CurrentSession) -> Json<UserResponse> {
    let settings = state.settings();
    Json(UserResponse::from_user(
        session.user_id,
        session.username,
        session.is_admin,
        &settings,
    ))
}
