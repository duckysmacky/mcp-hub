use std::path::PathBuf;

use common::{McpApp, TestApp, config_raw, connect, fake_mcp_path, read_json_rpc, state_with};
use mcp_hub::{
    cli,
    config::{Settings, SignupMode},
    db,
};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

mod common;

const PASSWORD: &str = "correct horse battery";

fn binary_custom_server() -> Value {
    json!({
        "mode": "stdio",
        "runtime": "binary",
        "package": fake_mcp_path(),
        "bin_args": [],
        "env": [{ "name": "TOKEN" }],
    })
}

#[sqlx::test]
async fn first_user_setup_creates_an_admin_even_in_invite_only_mode(pool: PgPool) {
    let mut settings = Settings::default();
    settings.server.signup = SignupMode::InviteOnly;
    settings.admin.first_user_setup = true;
    let app = TestApp::serve(state_with(pool, config_raw(settings, PathBuf::new()), "")).await;

    let before: Value = app
        .get("/api/auth/config", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        before,
        json!({ "signup": "invite-only", "needs_setup": true })
    );

    let first = app.signup("founder", PASSWORD).await;
    assert_eq!(first.status(), StatusCode::CREATED);
    let founder: Value = first.json().await.unwrap();
    assert_eq!(founder["is_admin"], true);
    assert_eq!(founder["admin_capabilities"]["manage_users"], true);

    let after: Value = app
        .get("/api/auth/config", None)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        after,
        json!({ "signup": "invite-only", "needs_setup": false })
    );

    // Subsequent sign-ups without an invite are rejected.
    let second = app.signup("bob", PASSWORD).await;
    assert_eq!(second.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn admin_invite_grants_admin_and_regular_invite_does_not(pool: PgPool) {
    let mut settings = Settings::default();
    settings.server.signup = SignupMode::InviteOnly;
    settings.admin.first_user_setup = false;
    let app = TestApp::serve(state_with(
        pool.clone(),
        config_raw(settings, PathBuf::new()),
        "",
    ))
    .await;

    let admin_code = cli::create_invite_with_role(&pool, 7, Some("for admin"), true)
        .await
        .unwrap();
    let user_code = cli::create_invite(&pool, 7, Some("for user"))
        .await
        .unwrap();

    let admin_res = app
        .post(
            "/api/auth/signup",
            None,
            json!({ "username": "alice", "password": PASSWORD, "invite_code": admin_code.as_str() }),
        )
        .await;
    assert_eq!(admin_res.status(), StatusCode::CREATED);
    assert_eq!(admin_res.json::<Value>().await.unwrap()["is_admin"], true);

    let user_res = app
        .post(
            "/api/auth/signup",
            None,
            json!({ "username": "bob", "password": PASSWORD, "invite_code": user_code.as_str() }),
        )
        .await;
    assert_eq!(user_res.status(), StatusCode::CREATED);
    let bob: Value = user_res.json().await.unwrap();
    assert_eq!(bob["is_admin"], false);
    assert_eq!(bob["admin_capabilities"]["manage_users"], false);
}

#[sqlx::test]
async fn admin_can_bypass_catalog_only_for_custom_servers_until_demoted(pool: PgPool) {
    let app = McpApp::spawn(pool.clone(), "", |settings| {
        settings.catalog.allow_custom_servers = false;
        settings.admin.allow_custom_servers = true;
    })
    .await;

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

    // Non-admin bob sees custom_servers = false and is rejected.
    let bob_settings: Value = app
        .get("/api/catalog/settings", Some(&bob))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(bob_settings["custom_servers"], false);
    let bob_create = app
        .post(
            "/api/instances",
            Some(&bob),
            json!({ "slug": "mine", "custom": binary_custom_server() }),
        )
        .await;
    assert_eq!(bob_create.status(), StatusCode::BAD_REQUEST);

    // Admin alice sees custom_servers = true and can create, start, and run a custom server.
    let alice_settings: Value = app
        .get("/api/catalog/settings", Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(alice_settings["custom_servers"], true);

    let created = app
        .post(
            "/api/instances",
            Some(&alice),
            json!({ "slug": "admin-custom", "custom": binary_custom_server() }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let id = created.json::<Value>().await.unwrap()["id"]
        .as_i64()
        .unwrap();

    let set_env = app
        .send_json(
            Method::PUT,
            &format!("/api/instances/{id}/env/TOKEN"),
            Some(&alice),
            json!({ "value": "secret-val" }),
        )
        .await;
    assert_eq!(set_env.status(), StatusCode::NO_CONTENT);

    let started = app
        .post(
            &format!("/api/instances/{id}/start"),
            Some(&alice),
            json!({}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::NO_CONTENT);

    let tokens = connect(&app, &alice, "admin-custom").await;
    let (session, _) = app.initialize("admin-custom", &tokens.access_token).await;
    let call = app
        .call_tool(
            "admin-custom",
            &tokens.access_token,
            &session,
            "echo",
            json!({ "msg": "hi" }),
        )
        .await;
    assert_eq!(call.status(), StatusCode::OK);
    let rpc = read_json_rpc(call).await;
    assert_eq!(rpc["result"]["isError"], Value::Null);

    // Demoting alice revokes her custom-server access immediately.
    cli::demote_user(&pool, "alice", &app.state.config)
        .await
        .unwrap();
    let after = app
        .mcp_post(
            "admin-custom",
            Some(&tokens.access_token),
            None,
            &common::initialize_message(),
        )
        .await;
    assert_eq!(after.status(), StatusCode::NOT_FOUND);

    let instance: Value = app
        .get(&format!("/api/instances/{id}"), Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(instance["needs_attention"], "custom_disabled");
    assert_eq!(instance["enabled"], false);
    assert!(
        !db::users::find_by_username(&pool, "alice")
            .await
            .unwrap()
            .unwrap()
            .is_admin
    );
}
