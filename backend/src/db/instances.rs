//! Every query that takes a request's id also takes the user id, so ownership can't
//! be forgotten: another user's instance simply isn't found.

use std::collections::HashMap;

use sqlx::{PgPool, types::Json};
use time::OffsetDateTime;

use crate::{
    bridge::tools::ToolSummary,
    catalog::CustomServer,
    crypto,
    error::{ApiError, conflict_on_duplicate},
};

/// Stops a misbehaving server's endless pages from growing the row forever.
const MAX_STORED_TOOLS: i32 = 5000;

const SLUG_TAKEN: &str = "you already have an instance with this slug";
const PROFILE_LABEL_TAKEN: &str = "this instance already has a profile with that name";

pub const DEFAULT_PROFILE_LABEL: &str = "Default";
pub const MAX_PROFILES_PER_INSTANCE: i64 = 10;
pub const MAX_PROFILE_LABEL_CHARS: usize = 40;

pub struct Instance {
    pub id: i64,
    pub user_id: i64,
    pub slug: String,
    pub server_id: String,
    pub enabled: bool,
    pub needs_attention: Option<String>,
    pub disabled_tools: Json<Vec<String>>,
    /// A user's own definition. `None` means `server_id` names a catalog server.
    pub custom: Option<Json<CustomServer>>,
    /// When set, multi-profile calls without `hub_profile` use this profile. `None` = ask.
    pub fallback_profile_id: Option<i64>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub id: i64,
    pub instance_id: i64,
    pub label: String,
    pub created_at: OffsetDateTime,
}

pub enum DeleteProfileResult {
    Deleted,
    NotFound,
    LastProfile,
}

pub struct EnvEntry {
    pub env_var: String,
    pub updated_at: OffsetDateTime,
}

pub struct EnvCiphertext {
    pub env_var: String,
    pub ciphertext: Vec<u8>,
    pub format_version: i16,
}

/// Trims and validates a profile label: 1-40 characters, no control characters.
pub fn normalize_profile_label(raw: &str) -> Result<String, &'static str> {
    let label = raw.trim();
    let len = label.chars().count();
    if len == 0 || len > MAX_PROFILE_LABEL_CHARS {
        return Err("profile name must be between 1 and 40 characters");
    }
    if label.chars().any(char::is_control) {
        return Err("profile name must not contain control characters");
    }
    Ok(label.to_owned())
}

/// Checks `^[a-z0-9][a-z0-9-]{0,62}$`, which the database also enforces.
pub fn is_valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    slug.len() <= 63
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|next| next.is_ascii_lowercase() || next.is_ascii_digit() || next == '-')
}

pub async fn create(
    pool: &PgPool,
    user_id: i64,
    slug: &str,
    server_id: &str,
    custom: Option<&CustomServer>,
) -> Result<Instance, ApiError> {
    let mut transaction = pool.begin().await?;
    let instance = sqlx::query_as!(
        Instance,
        r#"INSERT INTO instances (user_id, slug, server_id, custom)
           VALUES ($1, $2, $3, $4)
           RETURNING id, user_id, slug, server_id, enabled, needs_attention,
                     disabled_tools AS "disabled_tools: Json<Vec<String>>",
                     custom AS "custom?: Json<CustomServer>",
                     fallback_profile_id, created_at, updated_at"#,
        user_id,
        slug,
        server_id,
        custom.map(Json) as _,
    )
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| conflict_on_duplicate(error, SLUG_TAKEN))?;

    sqlx::query!(
        "INSERT INTO instance_profiles (instance_id, label) VALUES ($1, $2)",
        instance.id,
        DEFAULT_PROFILE_LABEL,
    )
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;
    Ok(instance)
}

pub async fn count(pool: &PgPool, user_id: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM instances WHERE user_id = $1"#,
        user_id,
    )
    .fetch_one(pool)
    .await
}

pub async fn list(pool: &PgPool, user_id: i64) -> Result<Vec<Instance>, sqlx::Error> {
    sqlx::query_as!(
        Instance,
        r#"SELECT id, user_id, slug, server_id, enabled, needs_attention,
                  disabled_tools AS "disabled_tools: Json<Vec<String>>",
                  custom AS "custom?: Json<CustomServer>",
                  fallback_profile_id, created_at, updated_at
           FROM instances WHERE user_id = $1 ORDER BY slug"#,
        user_id,
    )
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, user_id: i64, id: i64) -> Result<Option<Instance>, sqlx::Error> {
    sqlx::query_as!(
        Instance,
        r#"SELECT id, user_id, slug, server_id, enabled, needs_attention,
                  disabled_tools AS "disabled_tools: Json<Vec<String>>",
                  custom AS "custom?: Json<CustomServer>",
                  fallback_profile_id, created_at, updated_at
           FROM instances WHERE id = $1 AND user_id = $2"#,
        id,
        user_id,
    )
    .fetch_optional(pool)
    .await
}

pub async fn find_by_slug(
    pool: &PgPool,
    user_id: i64,
    slug: &str,
) -> Result<Option<Instance>, sqlx::Error> {
    sqlx::query_as!(
        Instance,
        r#"SELECT id, user_id, slug, server_id, enabled, needs_attention,
                  disabled_tools AS "disabled_tools: Json<Vec<String>>",
                  custom AS "custom?: Json<CustomServer>",
                  fallback_profile_id, created_at, updated_at
           FROM instances WHERE user_id = $1 AND slug = $2"#,
        user_id,
        slug,
    )
    .fetch_optional(pool)
    .await
}

/// Changes the given fields; `None` leaves a field as it is.
/// For `fallback_profile_id`: `None` leaves it unchanged, `Some(None)` sets "ask",
/// and `Some(Some(id))` sets that profile.
pub async fn update(
    pool: &PgPool,
    user_id: i64,
    id: i64,
    slug: Option<&str>,
    disabled_tools: Option<&[String]>,
    fallback_profile_id: Option<Option<i64>>,
) -> Result<Option<Instance>, ApiError> {
    let update_fallback = fallback_profile_id.is_some();
    let new_fallback = fallback_profile_id.flatten();
    sqlx::query_as!(
        Instance,
        r#"UPDATE instances
           SET slug = COALESCE($3, slug),
               disabled_tools = COALESCE($4, disabled_tools),
               fallback_profile_id = CASE WHEN $5 THEN $6 ELSE fallback_profile_id END,
               updated_at = now()
           WHERE id = $1 AND user_id = $2
           RETURNING id, user_id, slug, server_id, enabled, needs_attention,
                     disabled_tools AS "disabled_tools: Json<Vec<String>>",
                     custom AS "custom?: Json<CustomServer>",
                     fallback_profile_id, created_at, updated_at"#,
        id,
        user_id,
        slug,
        disabled_tools.map(Json) as _,
        update_fallback,
        new_fallback,
    )
    .fetch_optional(pool)
    .await
    .map_err(|error| conflict_on_duplicate(error, SLUG_TAKEN))
}

/// Replaces a custom instance's definition. Returns false for any other instance.
pub async fn update_custom(
    pool: &PgPool,
    user_id: i64,
    id: i64,
    custom: &CustomServer,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE instances SET custom = $3, updated_at = now()
         WHERE id = $1 AND user_id = $2 AND custom IS NOT NULL",
        id,
        user_id,
        Json(custom) as _,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn delete(pool: &PgPool, user_id: i64, id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "DELETE FROM instances WHERE id = $1 AND user_id = $2",
        id,
        user_id,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

pub async fn set_enabled(
    pool: &PgPool,
    user_id: i64,
    id: i64,
    enabled: bool,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "UPDATE instances SET enabled = $3, updated_at = now() WHERE id = $1 AND user_id = $2",
        id,
        user_id,
        enabled,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Flags instances whose server left the catalog or was turned off, and clears the flag
/// if it came back. A returning server stays disabled until its owner starts it again.
pub async fn sync_with_catalog(
    pool: &PgPool,
    enabled_server_ids: &[String],
    disabled_server_ids: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE instances
         SET enabled = false, needs_attention = 'server_removed', updated_at = now()
         WHERE custom IS NULL
           AND NOT (server_id = ANY($1) OR server_id = ANY($2))
           AND needs_attention IS DISTINCT FROM 'server_removed'",
        enabled_server_ids,
        disabled_server_ids,
    )
    .execute(pool)
    .await?;
    sqlx::query!(
        "UPDATE instances
         SET enabled = false, needs_attention = 'server_disabled', updated_at = now()
         WHERE server_id = ANY($1) AND needs_attention IS DISTINCT FROM 'server_disabled'",
        disabled_server_ids,
    )
    .execute(pool)
    .await?;
    sqlx::query!(
        "UPDATE instances SET needs_attention = NULL, updated_at = now()
         WHERE server_id = ANY($1) AND needs_attention IN ('server_removed', 'server_disabled')",
        enabled_server_ids,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Flags custom instances whose owner is not allowed to run that kind of custom server, and
/// clears the flag for owners who are allowed. Returning instances stay disabled until started again.
/// Returns the ids of instances that were newly disabled.
pub async fn sync_custom_servers(
    pool: &PgPool,
    local_allowed: bool,
    remote_allowed: bool,
    admin_allowed: bool,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query!(
        "UPDATE instances
         SET needs_attention = NULL, updated_at = now()
         FROM users
         WHERE instances.user_id = users.id
           AND instances.custom IS NOT NULL
           AND instances.needs_attention = 'custom_disabled'
           AND ((CASE WHEN instances.custom->>'type' = 'remote' THEN $2::boolean ELSE $1 END)
                OR ($3 AND users.is_admin))",
        local_allowed,
        remote_allowed,
        admin_allowed,
    )
    .execute(pool)
    .await?;
    sqlx::query_scalar!(
        "UPDATE instances
         SET enabled = false, needs_attention = 'custom_disabled', updated_at = now()
         FROM users
         WHERE instances.user_id = users.id
           AND instances.custom IS NOT NULL
           AND instances.needs_attention IS DISTINCT FROM 'custom_disabled'
           AND NOT ((CASE WHEN instances.custom->>'type' = 'remote' THEN $2::boolean ELSE $1 END)
                    OR ($3 AND users.is_admin))
         RETURNING instances.id",
        local_allowed,
        remote_allowed,
        admin_allowed,
    )
    .fetch_all(pool)
    .await
}

/// The ids of custom instances owned by a specific user.
pub async fn custom_ids_of_user(pool: &PgPool, user_id: i64) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT id FROM instances WHERE user_id = $1 AND custom IS NOT NULL",
        user_id,
    )
    .fetch_all(pool)
    .await
}

/// Counts how many instances reference each catalog server id.
pub async fn counts_by_server(pool: &PgPool) -> Result<HashMap<String, i64>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT server_id, COUNT(*) AS "count!"
           FROM instances
           WHERE custom IS NULL
           GROUP BY server_id"#
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.server_id, row.count))
        .collect())
}

/// Remembers what `tools/list` returned, for the tool filter UI. A later page of a
/// paginated list adds to what the first one stored.
pub async fn record_tools(
    pool: &PgPool,
    id: i64,
    tools: &[ToolSummary],
    is_later_page: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE instances
         SET last_tools = CASE WHEN $3 THEN last_tools || $2 ELSE $2 END
         WHERE id = $1 AND (NOT $3 OR jsonb_array_length(last_tools) < $4)",
        id,
        Json(tools) as _,
        is_later_page,
        MAX_STORED_TOOLS,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The caller must have checked that the instance belongs to the user.
pub async fn last_tools(pool: &PgPool, id: i64) -> Result<Vec<ToolSummary>, sqlx::Error> {
    let tools = sqlx::query_scalar!(
        r#"SELECT last_tools AS "last_tools: Json<Vec<ToolSummary>>"
           FROM instances WHERE id = $1"#,
        id,
    )
    .fetch_optional(pool)
    .await?;
    Ok(tools.map_or_else(Vec::new, |tools| tools.0))
}

/// Clears the flag left by a password reset, once the owner starts the instance again.
pub async fn clear_secrets_reset(pool: &PgPool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE instances SET needs_attention = NULL
         WHERE id = $1 AND needs_attention = 'secrets_reset'",
        id,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The ids of every instance of a catalog server, whoever owns them.
pub async fn ids_of_server(pool: &PgPool, server_id: &str) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar!("SELECT id FROM instances WHERE server_id = $1", server_id)
        .fetch_all(pool)
        .await
}

/// Profiles of an instance, oldest first (so the default profile comes first).
/// The caller must have checked that the instance belongs to the user.
pub async fn list_profiles(pool: &PgPool, instance_id: i64) -> Result<Vec<Profile>, sqlx::Error> {
    sqlx::query_as!(
        Profile,
        "SELECT id, instance_id, label, created_at
         FROM instance_profiles
         WHERE instance_id = $1
         ORDER BY id",
        instance_id,
    )
    .fetch_all(pool)
    .await
}

/// Looks up one profile, checking that its instance belongs to `user_id`.
pub async fn get_profile(
    pool: &PgPool,
    user_id: i64,
    instance_id: i64,
    profile_id: i64,
) -> Result<Option<Profile>, sqlx::Error> {
    sqlx::query_as!(
        Profile,
        "SELECT p.id, p.instance_id, p.label, p.created_at
         FROM instance_profiles p
         JOIN instances i ON i.id = p.instance_id
         WHERE p.id = $1 AND p.instance_id = $2 AND i.user_id = $3",
        profile_id,
        instance_id,
        user_id,
    )
    .fetch_optional(pool)
    .await
}

/// Adds a profile to an owned instance, enforcing the per-instance cap atomically.
pub async fn create_profile(
    pool: &PgPool,
    user_id: i64,
    instance_id: i64,
    label: &str,
) -> Result<Profile, ApiError> {
    let mut transaction = pool.begin().await?;
    let owned = sqlx::query_scalar!(
        "SELECT id FROM instances WHERE id = $1 AND user_id = $2 FOR UPDATE",
        instance_id,
        user_id,
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if owned.is_none() {
        return Err(ApiError::NotFound);
    }

    let existing = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM instance_profiles WHERE instance_id = $1"#,
        instance_id,
    )
    .fetch_one(&mut *transaction)
    .await?;
    if existing >= MAX_PROFILES_PER_INSTANCE {
        return Err(ApiError::Conflict(format!(
            "an instance can have at most {MAX_PROFILES_PER_INSTANCE} profiles"
        )));
    }

    let profile = sqlx::query_as!(
        Profile,
        "INSERT INTO instance_profiles (instance_id, label)
         VALUES ($1, $2)
         RETURNING id, instance_id, label, created_at",
        instance_id,
        label,
    )
    .fetch_one(&mut *transaction)
    .await
    .map_err(|error| conflict_on_duplicate(error, PROFILE_LABEL_TAKEN))?;

    sqlx::query!(
        "UPDATE instances SET updated_at = now() WHERE id = $1",
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;
    Ok(profile)
}

pub async fn rename_profile(
    pool: &PgPool,
    user_id: i64,
    instance_id: i64,
    profile_id: i64,
    label: &str,
) -> Result<Option<Profile>, ApiError> {
    let profile = sqlx::query_as!(
        Profile,
        "UPDATE instance_profiles p
         SET label = $4
         FROM instances i
         WHERE p.id = $1 AND p.instance_id = $2 AND i.id = p.instance_id AND i.user_id = $3
         RETURNING p.id, p.instance_id, p.label, p.created_at",
        profile_id,
        instance_id,
        user_id,
        label,
    )
    .fetch_optional(pool)
    .await
    .map_err(|error| conflict_on_duplicate(error, PROFILE_LABEL_TAKEN))?;
    if profile.is_some() {
        sqlx::query!(
            "UPDATE instances SET updated_at = now() WHERE id = $1",
            instance_id,
        )
        .execute(pool)
        .await?;
    }
    Ok(profile)
}

/// Removes one profile. Refuses to remove the last remaining profile of an instance.
pub async fn delete_profile(
    pool: &PgPool,
    user_id: i64,
    instance_id: i64,
    profile_id: i64,
) -> Result<DeleteProfileResult, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let owned = sqlx::query_scalar!(
        "SELECT id FROM instances WHERE id = $1 AND user_id = $2 FOR UPDATE",
        instance_id,
        user_id,
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if owned.is_none() {
        return Ok(DeleteProfileResult::NotFound);
    }

    let exists = sqlx::query_scalar!(
        "SELECT id FROM instance_profiles WHERE id = $1 AND instance_id = $2",
        profile_id,
        instance_id,
    )
    .fetch_optional(&mut *transaction)
    .await?;
    if exists.is_none() {
        return Ok(DeleteProfileResult::NotFound);
    }

    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM instance_profiles WHERE instance_id = $1"#,
        instance_id,
    )
    .fetch_one(&mut *transaction)
    .await?;
    if total <= 1 {
        return Ok(DeleteProfileResult::LastProfile);
    }

    sqlx::query!(
        "DELETE FROM instance_profiles WHERE id = $1 AND instance_id = $2",
        profile_id,
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;
    sqlx::query!(
        "UPDATE instances SET updated_at = now() WHERE id = $1",
        instance_id,
    )
    .execute(&mut *transaction)
    .await?;

    transaction.commit().await?;
    Ok(DeleteProfileResult::Deleted)
}

/// The caller must have checked that the profile's instance belongs to the user.
pub async fn set_env(
    pool: &PgPool,
    profile_id: i64,
    env_var: &str,
    ciphertext: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO instance_env (profile_id, env_var, ciphertext, format_version)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (profile_id, env_var)
         DO UPDATE SET ciphertext = EXCLUDED.ciphertext,
                       format_version = EXCLUDED.format_version,
                       updated_at = now()",
        profile_id,
        env_var,
        ciphertext,
        crypto::ENV_FORMAT_V2,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The caller must have checked that the profile's instance belongs to the user.
pub async fn delete_env(
    pool: &PgPool,
    profile_id: i64,
    env_var: &str,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "DELETE FROM instance_env WHERE profile_id = $1 AND env_var = $2",
        profile_id,
        env_var,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Names and dates only: nothing the API returns ever touches a ciphertext.
pub async fn list_env(pool: &PgPool, profile_id: i64) -> Result<Vec<EnvEntry>, sqlx::Error> {
    sqlx::query_as!(
        EnvEntry,
        "SELECT env_var, updated_at FROM instance_env WHERE profile_id = $1 ORDER BY env_var",
        profile_id,
    )
    .fetch_all(pool)
    .await
}

pub async fn env_ciphertexts(
    pool: &PgPool,
    profile_id: i64,
) -> Result<Vec<EnvCiphertext>, sqlx::Error> {
    sqlx::query_as!(
        EnvCiphertext,
        "SELECT env_var, ciphertext, format_version FROM instance_env WHERE profile_id = $1",
        profile_id,
    )
    .fetch_all(pool)
    .await
}
