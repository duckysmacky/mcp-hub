use std::path::PathBuf;

use common::{TestApp, config_raw, state_with};
use mcp_hub::{
    cli,
    config::{Settings, SignupMode},
};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

mod common;

const PASSWORD: &str = "correct horse battery";

async fn spawn_with_settings(pool: PgPool, settings: Settings, path: PathBuf) -> TestApp {
    TestApp::serve(state_with(pool, config_raw(settings, path), "")).await
}

#[sqlx::test]
async fn non_admins_and_disabled_capabilities_are_forbidden(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.server.signup = SignupMode::Enabled;
    settings.admin.first_user_setup = false;
    settings.admin.manage_config = false;
    let app = spawn_with_settings(pool.clone(), settings, dir.path().join("settings.toml")).await;

    assert_eq!(
        app.signup("alice", PASSWORD).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(
        app.signup("bob", PASSWORD).await.status(),
        StatusCode::CREATED
    );
    cli::promote_user(&pool, "alice").await.unwrap();

    let alice = app.login("alice", PASSWORD).await;
    let bob = app.login("bob", PASSWORD).await;

    // Non-admin gets 403 on all admin routes.
    for path in [
        "/api/admin/users",
        "/api/admin/invites",
        "/api/admin/config",
    ] {
        assert_eq!(
            app.get(path, Some(&bob)).await.status(),
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }

    // Admin can reach enabled routes, but gets 403 when the capability toggle is off.
    assert_eq!(
        app.get("/api/admin/users", Some(&alice)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        app.get("/api/admin/config", Some(&alice)).await.status(),
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn admin_can_manage_users_with_self_and_last_admin_protections(pool: PgPool) {
    let mut settings = Settings::default();
    settings.server.signup = SignupMode::Enabled;
    settings.admin.first_user_setup = true;
    let app = spawn_with_settings(pool.clone(), settings, PathBuf::new()).await;

    let alice_res: Value = app.signup("alice", PASSWORD).await.json().await.unwrap();
    let bob_res: Value = app.signup("bob", PASSWORD).await.json().await.unwrap();
    let alice_id = alice_res["id"].as_i64().unwrap();
    let bob_id = bob_res["id"].as_i64().unwrap();

    let alice = app.login("alice", PASSWORD).await;
    let bob = app.login("bob", PASSWORD).await;

    // List shows both users with admin flag and instance count.
    let users: Vec<Value> = app
        .get("/api/admin/users", Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(users.len(), 2);
    assert_eq!(users[0]["username"], "alice");
    assert_eq!(users[0]["is_admin"], true);
    assert_eq!(users[1]["username"], "bob");
    assert_eq!(users[1]["is_admin"], false);

    // Self-demote, self-disable, and self-reset are rejected.
    assert_eq!(
        app.post(
            &format!("/api/admin/users/{alice_id}/demote"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.post(
            &format!("/api/admin/users/{alice_id}/disable"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        app.post(
            &format!("/api/admin/users/{alice_id}/reset-password"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Promote bob -> bob immediately becomes admin without re-logging in.
    assert_eq!(
        app.post(
            &format!("/api/admin/users/{bob_id}/promote"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let bob_me: Value = app
        .get("/api/auth/me", Some(&bob))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(bob_me["is_admin"], true);

    // Demote bob -> bob loses admin access immediately.
    assert_eq!(
        app.post(
            &format!("/api/admin/users/{bob_id}/demote"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.get("/api/admin/users", Some(&bob)).await.status(),
        StatusCode::FORBIDDEN
    );

    // Disable & enable bob.
    assert_eq!(
        app.post(
            &format!("/api/admin/users/{bob_id}/disable"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.get("/api/auth/me", Some(&bob)).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.post(
            &format!("/api/admin/users/{bob_id}/enable"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    // Reset bob's password and verify login with the generated password.
    let reset: Value = app
        .post(
            &format!("/api/admin/users/{bob_id}/reset-password"),
            Some(&alice),
            json!({}),
        )
        .await
        .json()
        .await
        .unwrap();
    let new_password = reset["password"].as_str().unwrap();
    assert!(!new_password.is_empty());
    app.login("bob", new_password).await;
}

#[sqlx::test]
async fn admin_can_create_list_and_revoke_invites(pool: PgPool) {
    let mut settings = Settings::default();
    settings.server.signup = SignupMode::InviteOnly;
    settings.admin.first_user_setup = true;
    let app = spawn_with_settings(pool, settings, PathBuf::new()).await;

    assert_eq!(
        app.signup("alice", PASSWORD).await.status(),
        StatusCode::CREATED
    );
    let alice = app.login("alice", PASSWORD).await;

    let created = app
        .post(
            "/api/admin/invites",
            Some(&alice),
            json!({ "days": 3, "note": "co-admin", "is_admin": true }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let invite: Value = created.json().await.unwrap();
    let code = invite["code"].as_str().unwrap();
    assert!(code.starts_with("mcphub_inv_"));
    assert_eq!(invite["is_admin"], true);

    // Claim the admin invite.
    let bob_res = app
        .post(
            "/api/auth/signup",
            None,
            json!({ "username": "bob", "password": PASSWORD, "invite_code": code }),
        )
        .await;
    assert_eq!(bob_res.status(), StatusCode::CREATED);
    assert_eq!(bob_res.json::<Value>().await.unwrap()["is_admin"], true);

    // Create another invite and revoke it.
    let second: Value = app
        .post(
            "/api/admin/invites",
            Some(&alice),
            json!({ "note": "temp" }),
        )
        .await
        .json()
        .await
        .unwrap();
    let second_id = second["id"].as_i64().unwrap();

    let list: Vec<Value> = app
        .get("/api/admin/invites", Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["used_by_username"], "bob");

    let revoked = app
        .client()
        .delete(format!("{}/api/admin/invites/{second_id}", app.address))
        .header("origin", app.public_url())
        .header("cookie", &alice)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
}

#[sqlx::test]
async fn admin_can_edit_and_hot_reload_config_without_altering_readonly_sections(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("settings.toml");
    let mut settings = Settings::default();
    settings.server.signup = SignupMode::InviteOnly;
    settings.admin.first_user_setup = true;
    settings.admin.manage_admins = false;
    let app = spawn_with_settings(pool, settings, settings_path.clone()).await;

    assert_eq!(
        app.signup("alice", PASSWORD).await.status(),
        StatusCode::CREATED
    );
    let alice = app.login("alice", PASSWORD).await;

    let current: Value = app
        .get("/api/admin/config", Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(current["writable"], true);
    assert_eq!(current["readonly"]["admin"]["manage_admins"], false);

    // Modify signup mode -> enabled, change a rate limit, and save.
    let mut editable = current["editable"].clone();
    editable["server"]["signup"] = json!("enabled");
    editable["limits"]["max_instances_per_user"] = json!(42);

    let updated = app
        .send_json(Method::PUT, "/api/admin/config", Some(&alice), editable)
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let body: Value = updated.json().await.unwrap();
    assert_eq!(body["editable"]["server"]["signup"], "enabled");
    assert_eq!(body["editable"]["limits"]["max_instances_per_user"], 42);
    // Operator-controlled admin section stayed untouched.
    assert_eq!(body["readonly"]["admin"]["manage_admins"], false);

    // Live reload worked immediately: /api/auth/config reflects signup = enabled!
    let auth_cfg: Value = app
        .get("/api/auth/config", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(auth_cfg["signup"], "enabled");

    // And settings.toml was written cleanly to disk and parses back.
    let on_disk = Settings::load(&settings_path, true).unwrap();
    assert_eq!(on_disk.server.signup, SignupMode::Enabled);
    assert_eq!(on_disk.limits.max_instances_per_user, 42);
    assert!(!on_disk.admin.manage_admins);

    // Attempting to smuggle an `[admin]` field inside PUT is rejected (`deny_unknown_fields`).
    let mut bad = body["editable"].clone();
    bad["admin"] = json!({ "manage_admins": true });
    let rejected = app
        .send_json(Method::PUT, "/api/admin/config", Some(&alice), bad)
        .await;
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Invalid bounds are rejected with 400.
    let mut invalid = body["editable"].clone();
    invalid["http_mode"]["port_range"] = json!([42000, 41000]);
    let bad_bounds = app
        .send_json(Method::PUT, "/api/admin/config", Some(&alice), invalid)
        .await;
    assert_eq!(bad_bounds.status(), StatusCode::BAD_REQUEST);
}
