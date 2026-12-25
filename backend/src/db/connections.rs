//! OAuth connections to remote servers. The sealed parts are bound to their row's id, so they
//! are encrypted once it's known.

use sqlx::PgPool;
use time::OffsetDateTime;

use crate::{crypto::CryptoError, error::ApiError};

const ATTEMPT_TTL_SECS: f64 = 600.0;

pub struct NewAttempt<'a> {
    pub state_hash: &'a [u8],
    pub user_id: i64,
    pub profile_id: i64,
    pub server_url: &'a str,
    pub issuer: &'a str,
}

pub struct Attempt {
    pub id: i64,
    pub profile_id: i64,
    pub instance_id: i64,
    pub server_url: String,
    pub issuer: String,
    pub sealed: Vec<u8>,
}

pub struct Connection {
    pub id: i64,
    pub server_url: String,
    pub issuer: String,
    pub sealed: Vec<u8>,
    pub expires_at: Option<OffsetDateTime>,
    pub connected_at: OffsetDateTime,
    pub reconnect_required: bool,
}

/// Starts an attempt. A profile has one at a time, so an abandoned one stops working.
pub async fn create_attempt(
    pool: &PgPool,
    attempt: NewAttempt<'_>,
    seal: impl FnOnce(i64) -> Result<Vec<u8>, CryptoError>,
) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO connection_attempts
             (state_hash, user_id, profile_id, server_url, issuer, sealed, expires_at)
         VALUES ($1, $2, $3, $4, $5, ''::bytea, now() + make_interval(secs => $6))
         ON CONFLICT (profile_id) DO UPDATE
         SET state_hash = EXCLUDED.state_hash, user_id = EXCLUDED.user_id,
             server_url = EXCLUDED.server_url, issuer = EXCLUDED.issuer,
             sealed = EXCLUDED.sealed, expires_at = EXCLUDED.expires_at
         RETURNING id",
        attempt.state_hash,
        attempt.user_id,
        attempt.profile_id,
        attempt.server_url,
        attempt.issuer,
        ATTEMPT_TTL_SECS,
    )
    .fetch_one(&mut *transaction)
    .await?;
    sqlx::query!(
        "UPDATE connection_attempts SET sealed = $1 WHERE id = $2",
        seal(id)?,
        id,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// Finds and uses up an attempt. Only the user who started it can.
pub async fn take_attempt(
    pool: &PgPool,
    state_hash: &[u8],
    user_id: i64,
) -> Result<Option<Attempt>, sqlx::Error> {
    sqlx::query_as!(
        Attempt,
        "DELETE FROM connection_attempts
         USING instance_profiles
         WHERE connection_attempts.profile_id = instance_profiles.id
           AND connection_attempts.state_hash = $1
           AND connection_attempts.user_id = $2
           AND connection_attempts.expires_at > now()
         RETURNING connection_attempts.id, connection_attempts.profile_id,
                   instance_profiles.instance_id, connection_attempts.server_url,
                   connection_attempts.issuer, connection_attempts.sealed",
        state_hash,
        user_id,
    )
    .fetch_optional(pool)
    .await
}

/// Replaces a profile's connection. The new row gets a new id, so a refresh of the old
/// connection that finishes late can't overwrite it.
pub async fn store(
    pool: &PgPool,
    profile_id: i64,
    server_url: &str,
    issuer: &str,
    expires_at: Option<OffsetDateTime>,
    seal: impl FnOnce(i64) -> Result<Vec<u8>, CryptoError>,
) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    sqlx::query!(
        "DELETE FROM instance_connections WHERE profile_id = $1",
        profile_id,
    )
    .execute(&mut *transaction)
    .await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO instance_connections (profile_id, server_url, issuer, sealed, expires_at)
         VALUES ($1, $2, $3, ''::bytea, $4)
         RETURNING id",
        profile_id,
        server_url,
        issuer,
        expires_at,
    )
    .fetch_one(&mut *transaction)
    .await?;
    sqlx::query!(
        "UPDATE instance_connections SET sealed = $1 WHERE id = $2",
        seal(id)?,
        id,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// The caller must have checked that the profile's instance belongs to the user.
pub async fn get(pool: &PgPool, profile_id: i64) -> Result<Option<Connection>, sqlx::Error> {
    sqlx::query_as!(
        Connection,
        "SELECT id, server_url, issuer, sealed, expires_at, connected_at, reconnect_required
         FROM instance_connections WHERE profile_id = $1",
        profile_id,
    )
    .fetch_optional(pool)
    .await
}

/// True if any profile of the instance has a connection that needs reconnecting
/// (flagged expired, or bound to a different server URL).
pub async fn any_needs_reconnect(
    pool: &PgPool,
    instance_id: i64,
    server_url: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1
               FROM instance_connections c
               JOIN instance_profiles p ON p.id = c.profile_id
               WHERE p.instance_id = $1
                 AND (c.reconnect_required OR c.server_url <> $2)
           ) AS "exists!""#,
        instance_id,
        server_url,
    )
    .fetch_one(pool)
    .await
}

/// Stores refreshed tokens. False if the connection was replaced or removed meanwhile.
pub async fn update_tokens(
    pool: &PgPool,
    id: i64,
    sealed: &[u8],
    expires_at: Option<OffsetDateTime>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE instance_connections SET sealed = $2, expires_at = $3 WHERE id = $1",
        id,
        sealed,
        expires_at,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Flags a profile's connection that no longer works. False if that connection is gone.
pub async fn flag_expired(
    pool: &PgPool,
    profile_id: i64,
    connection_id: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE instance_connections
         SET reconnect_required = true
         WHERE id = $2 AND profile_id = $1",
        profile_id,
        connection_id,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Forgets a profile's connection and any login in progress. Turns the instance off only if no
/// other profile still has a connection. False if this profile has no connection.
pub async fn delete(
    pool: &PgPool,
    user_id: i64,
    instance_id: i64,
    profile_id: i64,
) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let owned = sqlx::query_scalar!(
        "SELECT i.id
         FROM instances i
         JOIN instance_profiles p ON p.instance_id = i.id
         WHERE i.id = $1 AND i.user_id = $2 AND p.id = $3
         FOR UPDATE OF i",
        instance_id,
        user_id,
        profile_id,
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if owned.is_none() {
        return Ok(false);
    }

    let removed = sqlx::query!(
        "DELETE FROM instance_connections WHERE profile_id = $1",
        profile_id,
    )
    .execute(&mut *transaction)
    .await?;
    if removed.rows_affected() == 0 {
        return Ok(false);
    }

    sqlx::query!(
        "DELETE FROM connection_attempts WHERE profile_id = $1",
        profile_id,
    )
    .execute(&mut *transaction)
    .await?;

    sqlx::query!(
        "UPDATE instances
         SET enabled = false, updated_at = now()
         WHERE id = $1
           AND NOT EXISTS (
               SELECT 1
               FROM instance_connections c
               JOIN instance_profiles p ON p.id = c.profile_id
               WHERE p.instance_id = $1
           )",
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;
    Ok(true)
}
