use sqlx::{PgPool, types::Json};
use time::OffsetDateTime;

use crate::{
    crypto::{CryptoError, KdfParams},
    error::{ApiError, conflict_on_duplicate},
};

pub const INVALID_INVITE: &str = "this invite code is not valid";
const SETUP_COMPLETE: &str = "initial setup is already complete";
const FIRST_USER_LOCK_KEY: i64 = 0x6d63_7068_7562_0001;
const ADMIN_ROLE_LOCK_KEY: i64 = 0x6d63_7068_7562_0002;

pub struct NewUser<'a> {
    pub username: &'a str,
    pub password_hash: &'a str,
    pub kek_salt: &'a [u8],
    pub kek_params: KdfParams,
    /// Consumed in the same transaction, so that a code can create only one account.
    pub invite_hash: Option<&'a [u8]>,
    /// When true and no users exist yet, the created account becomes an admin.
    pub first_user_setup: bool,
    /// When true, sign-up is only allowed if no users exist yet (e.g. invite-only or disabled mode).
    pub require_first_user: bool,
}

pub struct CreatedUser {
    pub id: i64,
    pub is_admin: bool,
}

pub struct UserCredentials {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
    pub kek_salt: Vec<u8>,
    pub kek_params: Json<KdfParams>,
    pub wrapped_dek: Vec<u8>,
    pub is_disabled: bool,
    pub is_admin: bool,
}

pub struct UserSummary {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub created_at: OffsetDateTime,
    pub disabled_at: Option<OffsetDateTime>,
}

pub struct UserAdminSummary {
    pub id: i64,
    pub username: String,
    pub is_admin: bool,
    pub created_at: OffsetDateTime,
    pub disabled_at: Option<OffsetDateTime>,
    pub instance_count: i64,
}

pub async fn is_empty(pool: &PgPool) -> Result<bool, sqlx::Error> {
    let has_any = sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "exists!""#)
        .fetch_one(pool)
        .await?;
    Ok(!has_any)
}

/// Creates a user. The DEK wrap is bound to the row id, so `wrap` runs once it's known.
pub async fn create(
    pool: &PgPool,
    user: NewUser<'_>,
    wrap: impl FnOnce(i64) -> Result<Vec<u8>, CryptoError>,
) -> Result<CreatedUser, ApiError> {
    let mut transaction = pool.begin().await?;
    let mut is_admin = false;

    if user.first_user_setup || user.require_first_user {
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", FIRST_USER_LOCK_KEY)
            .execute(&mut *transaction)
            .await?;
        let has_any = sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM users) AS "exists!""#)
            .fetch_one(&mut *transaction)
            .await?;
        if !has_any && user.first_user_setup {
            is_admin = true;
        } else if user.require_first_user {
            return Err(ApiError::Forbidden(SETUP_COMPLETE));
        }
    }

    let id = sqlx::query_scalar!(
        "INSERT INTO users (username, password_hash, kek_salt, kek_params, wrapped_dek, is_admin)
         VALUES ($1, $2, $3, $4, ''::bytea, $5)
         RETURNING id",
        user.username,
        user.password_hash,
        user.kek_salt,
        Json(user.kek_params) as _,
        is_admin,
    )
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| conflict_on_duplicate(error, "username is taken"))?;

    if let Some(invite_hash) = user.invite_hash {
        let invite_is_admin = sqlx::query_scalar!(
            "UPDATE invites SET used_at = now(), used_by = $2
             WHERE code_hash = $1 AND used_at IS NULL AND expires_at > now()
             RETURNING is_admin",
            invite_hash,
            id,
        )
        .fetch_optional(&mut *transaction)
        .await?;
        match invite_is_admin {
            Some(true) => is_admin = true,
            Some(false) => {}
            None => return Err(ApiError::Forbidden(INVALID_INVITE)),
        }
    }

    sqlx::query!(
        "UPDATE users SET wrapped_dek = $1, is_admin = $2 WHERE id = $3",
        wrap(id)?,
        is_admin,
        id,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(CreatedUser { id, is_admin })
}

pub async fn find_by_id(pool: &PgPool, id: i64) -> Result<Option<UserCredentials>, sqlx::Error> {
    sqlx::query_as!(
        UserCredentials,
        r#"SELECT id, username, password_hash, kek_salt,
                  kek_params AS "kek_params: Json<KdfParams>", wrapped_dek,
                  disabled_at IS NOT NULL AS "is_disabled!",
                  is_admin
           FROM users WHERE id = $1"#,
        id,
    )
    .fetch_optional(pool)
    .await
}

pub struct NewPassword<'a> {
    pub password_hash: &'a str,
    pub kek_salt: &'a [u8],
    pub kek_params: KdfParams,
    pub wrapped_dek: &'a [u8],
}

/// Stores a new password and logs out every web session except the one making the
/// change. OAuth grants keep working, because the DEK they wrap hasn't changed.
pub async fn change_password(
    pool: &PgPool,
    user_id: i64,
    keep_session_id: i64,
    password: NewPassword<'_>,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query!(
        "UPDATE users SET password_hash = $2, kek_salt = $3, kek_params = $4, wrapped_dek = $5
         WHERE id = $1",
        user_id,
        password.password_hash,
        password.kek_salt,
        Json(password.kek_params) as _,
        password.wrapped_dek,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "DELETE FROM web_sessions WHERE user_id = $1 AND id <> $2",
        user_id,
        keep_session_id,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await
}

pub async fn find_by_username(
    pool: &PgPool,
    username: &str,
) -> Result<Option<UserCredentials>, sqlx::Error> {
    sqlx::query_as!(
        UserCredentials,
        r#"SELECT id, username, password_hash, kek_salt,
                  kek_params AS "kek_params: Json<KdfParams>", wrapped_dek,
                  disabled_at IS NOT NULL AS "is_disabled!",
                  is_admin
           FROM users WHERE lower(username) = lower($1)"#,
        username,
    )
    .fetch_optional(pool)
    .await
}

pub async fn list(pool: &PgPool) -> Result<Vec<UserSummary>, sqlx::Error> {
    sqlx::query_as!(
        UserSummary,
        "SELECT id, username, is_admin, created_at, disabled_at FROM users ORDER BY id"
    )
    .fetch_all(pool)
    .await
}

pub async fn list_for_admin(pool: &PgPool) -> Result<Vec<UserAdminSummary>, sqlx::Error> {
    sqlx::query_as!(
        UserAdminSummary,
        r#"SELECT users.id, users.username, users.is_admin, users.created_at, users.disabled_at,
                  COUNT(instances.id) AS "instance_count!"
           FROM users
           LEFT JOIN instances ON instances.user_id = users.id
           GROUP BY users.id
           ORDER BY users.id"#
    )
    .fetch_all(pool)
    .await
}

/// Grants or revokes admin status. When `protect_last_admin` is true, refuses to demote
/// the last active admin so the hub cannot be locked out of GUI administration.
pub async fn set_admin(
    pool: &PgPool,
    user_id: i64,
    is_admin: bool,
    protect_last_admin: bool,
) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    if !is_admin && protect_last_admin {
        sqlx::query!("SELECT pg_advisory_xact_lock($1)", ADMIN_ROLE_LOCK_KEY)
            .execute(&mut *transaction)
            .await?;
        let other_admins = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!"
               FROM users
               WHERE is_admin = true AND disabled_at IS NULL AND id <> $1"#,
            user_id,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if other_admins == 0 {
            return Err(ApiError::Conflict(
                "cannot demote the last active admin".to_owned(),
            ));
        }
    }
    let result = sqlx::query!(
        "UPDATE users SET is_admin = $2 WHERE id = $1",
        user_id,
        is_admin,
    )
    .execute(&mut *transaction)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    transaction.commit().await?;
    Ok(())
}

/// Locks a user out: their sessions and grants go, along with every DEK wrap in them.
pub async fn disable(pool: &PgPool, user_id: i64) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query!(
        "UPDATE users SET disabled_at = now() WHERE id = $1 AND disabled_at IS NULL",
        user_id,
    )
    .execute(&mut *transaction)
    .await?;
    delete_access(&mut transaction, user_id).await?;
    transaction.commit().await
}

/// Locks a user out through the admin API, refusing to disable the last active admin.
pub async fn disable_guarded(pool: &PgPool, user_id: i64) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", ADMIN_ROLE_LOCK_KEY)
        .execute(&mut *transaction)
        .await?;
    let target_is_admin = sqlx::query_scalar!("SELECT is_admin FROM users WHERE id = $1", user_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(ApiError::NotFound)?;
    if target_is_admin {
        let other_admins = sqlx::query_scalar!(
            r#"SELECT COUNT(*) AS "count!"
               FROM users
               WHERE is_admin = true AND disabled_at IS NULL AND id <> $1"#,
            user_id,
        )
        .fetch_one(&mut *transaction)
        .await?;
        if other_admins == 0 {
            return Err(ApiError::Conflict(
                "cannot disable the last active admin".to_owned(),
            ));
        }
    }
    sqlx::query!(
        "UPDATE users SET disabled_at = now() WHERE id = $1 AND disabled_at IS NULL",
        user_id,
    )
    .execute(&mut *transaction)
    .await?;
    delete_access(&mut transaction, user_id).await?;
    transaction.commit().await?;
    Ok(())
}

/// Lets a user log in again. Their old grants stay gone.
pub async fn enable(pool: &PgPool, user_id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!("UPDATE users SET disabled_at = NULL WHERE id = $1", user_id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// An operator's password reset. The old DEK can't be recovered, so everything encrypted
/// under it and everything that wraps it is deleted (SECRETS.md).
pub async fn reset_password(
    pool: &PgPool,
    user_id: i64,
    password: NewPassword<'_>,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query!(
        "UPDATE users SET password_hash = $2, kek_salt = $3, kek_params = $4, wrapped_dek = $5
         WHERE id = $1",
        user_id,
        password.password_hash,
        password.kek_salt,
        Json(password.kek_params) as _,
        password.wrapped_dek,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "DELETE FROM instance_env
         WHERE profile_id IN (
             SELECT p.id FROM instance_profiles p
             JOIN instances i ON i.id = p.instance_id
             WHERE i.user_id = $1
         )",
        user_id,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "DELETE FROM instance_connections
         WHERE profile_id IN (
             SELECT p.id FROM instance_profiles p
             JOIN instances i ON i.id = p.instance_id
             WHERE i.user_id = $1
         )",
        user_id,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "DELETE FROM connection_attempts WHERE user_id = $1",
        user_id
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "UPDATE instances
         SET enabled = false, needs_attention = 'secrets_reset', updated_at = now()
         WHERE user_id = $1",
        user_id,
    )
    .execute(&mut *transaction)
    .await?;
    delete_access(&mut transaction, user_id).await?;
    transaction.commit().await
}

async fn delete_access(
    connection: &mut sqlx::PgConnection,
    user_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM web_sessions WHERE user_id = $1", user_id)
        .execute(&mut *connection)
        .await?;
    // Tokens and codes cascade from their grant.
    sqlx::query!("DELETE FROM oauth_grants WHERE user_id = $1", user_id)
        .execute(&mut *connection)
        .await?;
    Ok(())
}
