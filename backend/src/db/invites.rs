use sqlx::PgPool;
use time::OffsetDateTime;

pub struct Invite {
    pub id: i64,
    pub note: Option<String>,
    pub is_admin: bool,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub used_at: Option<OffsetDateTime>,
    pub used_by_username: Option<String>,
}

pub async fn create(
    pool: &PgPool,
    code_hash: &[u8],
    note: Option<&str>,
    valid_days: u32,
    is_admin: bool,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "INSERT INTO invites (code_hash, note, expires_at, is_admin)
         VALUES ($1, $2, now() + make_interval(days => $3), $4)
         RETURNING id",
        code_hash,
        note,
        valid_days as i32,
        is_admin,
    )
    .fetch_one(pool)
    .await
}

pub async fn list(pool: &PgPool) -> Result<Vec<Invite>, sqlx::Error> {
    sqlx::query_as!(
        Invite,
        r#"SELECT invites.id, invites.note, invites.is_admin,
                  invites.created_at, invites.expires_at, invites.used_at,
                  users.username AS "used_by_username?"
           FROM invites
           LEFT JOIN users ON users.id = invites.used_by
           ORDER BY invites.id"#
    )
    .fetch_all(pool)
    .await
}

/// Removes an invite nobody has used yet. Returns false if there is no such invite.
pub async fn revoke(pool: &PgPool, id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!("DELETE FROM invites WHERE id = $1 AND used_at IS NULL", id)
        .execute(pool)
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Spares a bad code the password hashing. Signing up still claims the invite atomically.
pub async fn is_usable(pool: &PgPool, code_hash: &[u8]) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM invites
               WHERE code_hash = $1 AND used_at IS NULL AND expires_at > now()
           ) AS "exists!""#,
        code_hash,
    )
    .fetch_one(pool)
    .await
}
