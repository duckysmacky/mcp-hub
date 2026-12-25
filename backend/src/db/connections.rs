//! OAuth connections to remote servers. The sealed parts are bound to their row's id, so they
//! are encrypted once it's known.

use sqlx::PgPool;
use time::OffsetDateTime;

use crate::{crypto::CryptoError, error::ApiError};

const ATTEMPT_TTL_SECS: f64 = 600.0;

pub struct NewAttempt<'a> {
    pub state_hash: &'a [u8],
    pub user_id: i64,
    pub instance_id: i64,
    pub server_url: &'a str,
    pub issuer: &'a str,
}

pub struct Attempt {
    pub id: i64,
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
}

/// Starts an attempt. An instance has one at a time, so an abandoned one stops working.
pub async fn create_attempt(
    pool: &PgPool,
    attempt: NewAttempt<'_>,
    seal: impl FnOnce(i64) -> Result<Vec<u8>, CryptoError>,
) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO connection_attempts
             (state_hash, user_id, instance_id, server_url, issuer, sealed, expires_at)
         VALUES ($1, $2, $3, $4, $5, ''::bytea, now() + make_interval(secs => $6))
         ON CONFLICT (instance_id) DO UPDATE
         SET state_hash = EXCLUDED.state_hash, user_id = EXCLUDED.user_id,
             server_url = EXCLUDED.server_url, issuer = EXCLUDED.issuer,
             sealed = EXCLUDED.sealed, expires_at = EXCLUDED.expires_at
         RETURNING id",
        attempt.state_hash,
        attempt.user_id,
        attempt.instance_id,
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
         WHERE state_hash = $1 AND user_id = $2 AND expires_at > now()
         RETURNING id, instance_id, server_url, issuer, sealed",
        state_hash,
        user_id,
    )
    .fetch_optional(pool)
    .await
}

/// Replaces an instance's connection. The new row gets a new id, so a refresh of the old
/// connection that finishes late can't overwrite it.
pub async fn store(
    pool: &PgPool,
    instance_id: i64,
    server_url: &str,
    issuer: &str,
    expires_at: Option<OffsetDateTime>,
    seal: impl FnOnce(i64) -> Result<Vec<u8>, CryptoError>,
) -> Result<(), ApiError> {
    let mut transaction = pool.begin().await?;
    sqlx::query!(
        "DELETE FROM instance_connections WHERE instance_id = $1",
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO instance_connections (instance_id, server_url, issuer, sealed, expires_at)
         VALUES ($1, $2, $3, ''::bytea, $4)
         RETURNING id",
        instance_id,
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
    sqlx::query!(
        "UPDATE instances SET needs_attention = NULL, updated_at = now()
         WHERE id = $1 AND needs_attention = 'reconnect_required'",
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(())
}

/// The caller must have checked that the instance belongs to the user.
pub async fn get(pool: &PgPool, instance_id: i64) -> Result<Option<Connection>, sqlx::Error> {
    sqlx::query_as!(
        Connection,
        "SELECT id, server_url, issuer, sealed, expires_at, connected_at
         FROM instance_connections WHERE instance_id = $1",
        instance_id,
    )
    .fetch_optional(pool)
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

/// Flags an instance whose connection no longer works. False if that connection is gone.
pub async fn flag_expired(
    pool: &PgPool,
    instance_id: i64,
    connection_id: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE instances SET needs_attention = 'reconnect_required', updated_at = now()
         WHERE id = $1
           AND EXISTS (
               SELECT 1 FROM instance_connections WHERE id = $2 AND instance_id = $1
           )",
        instance_id,
        connection_id,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Forgets a connection and any login in progress, and turns the instance off. False if it
/// has no connection.
pub async fn delete(pool: &PgPool, user_id: i64, instance_id: i64) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let turned_off = sqlx::query!(
        "UPDATE instances
         SET enabled = false, updated_at = now(),
             needs_attention = NULLIF(needs_attention, 'reconnect_required')
         WHERE id = $1 AND user_id = $2
           AND EXISTS (SELECT 1 FROM instance_connections WHERE instance_id = $1)",
        instance_id,
        user_id,
    )
    .execute(&mut *transaction)
    .await?;
    if turned_off.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query!(
        "DELETE FROM connection_attempts WHERE instance_id = $1",
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "DELETE FROM instance_connections WHERE instance_id = $1",
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(true)
}
