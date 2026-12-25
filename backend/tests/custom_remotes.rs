use common::{
    McpApp, connect, initialize_message, read_json_rpc,
    remote::{Behaviour, FakeRemote},
};
use mcp_hub::{config::Settings, db};
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

mod common;

const PASSWORD: &str = "correct horse battery";

async fn app(pool: PgPool, customize: impl FnOnce(&mut Settings)) -> (McpApp, String) {
    let app = McpApp::spawn(pool, "", |settings| {
        settings.catalog.allow_custom_remotes = true;
        settings.network.allow_http_urls = true;
        settings.network.allow_internal_addresses = true;
        settings.rate_limits.remote_connect = 1000;
        customize(settings);
    })
    .await;
    app.signup("alice", PASSWORD).await;
    let cookie = app.login("alice", PASSWORD).await;
    (app, cookie)
}

async fn create(app: &McpApp, cookie: &str, custom: Value) -> Response {
    let body = json!({ "slug": "mine", "custom": custom });
    app.post("/api/instances", Some(cookie), body).await
}

fn with_token(url: &str) -> Value {
    json!({
        "type": "remote",
        "url": url,
        "headers": { "Authorization": "Bearer {TOKEN}" },
        "env": [{ "name": "TOKEN", "required": true }],
    })
}

async fn error_of(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response.json().await.unwrap();
    body["error"].as_str().unwrap().to_owned()
}

#[sqlx::test]
async fn a_pasted_url_works_with_a_token(pool: PgPool) {
    let remote = FakeRemote::spawn(Behaviour {
        required_authorization: Some("Bearer my-token".to_owned()),
        ..Behaviour::default()
    })
    .await;
    let (app, cookie) = app(pool, |_| {}).await;
    let settings: Value = app
        .get("/api/catalog/settings", Some(&cookie))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        settings,
        json!({ "custom_servers": false, "custom_remotes": true })
    );

    let created = create(&app, &cookie, with_token(&remote.url())).await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.unwrap();
    assert_eq!(created["type"], "remote");
    assert_eq!(created["remote_url"], remote.url());
    assert_eq!(created["custom"]["type"], "remote");

    let id = &created["id"];
    let saved = app
        .send_json(
            Method::PUT,
            &format!("/api/instances/{id}/env/TOKEN"),
            Some(&cookie),
            json!({ "value": "my-token" }),
        )
        .await;
    assert_eq!(saved.status(), StatusCode::NO_CONTENT);
    let path = format!("/api/instances/{id}/start");
    app.post(&path, Some(&cookie), json!({})).await;
    let token = connect(&app, &cookie, "mine").await.access_token;
    let (_, initialized) = app.initialize("mine", &token).await;
    assert_eq!(initialized["result"]["serverInfo"]["name"], "fake-remote");

    // Otherwise a stolen web session could send the saved token elsewhere.
    let moved = app
        .send_json(
            Method::PATCH,
            &format!("/api/instances/{id}"),
            Some(&cookie),
            json!({ "custom": with_token("https://example.com/mcp") }),
        )
        .await;
    assert!(error_of(moved).await.contains("can't be changed"));
}

#[sqlx::test]
async fn unsafe_urls_are_refused(pool: PgPool) {
    let (app, cookie) = app(pool, |settings| {
        settings.network.allow_http_urls = false;
        settings.network.allow_internal_addresses = false;
    })
    .await;
    for (url, expected) in [
        ("http://example.com/mcp", "https"),
        ("https://127.0.0.1/mcp", "internal address"),
        ("https://localhost/mcp", "internal address"),
        ("https://169.254.169.254/", "internal address"),
        ("https://user:pass@example.com/", "username or password"),
        ("https://example.com/mcp?key=hunter2", "query string"),
        ("file:///etc/passwd", "https"),
        ("nonsense", "not valid"),
    ] {
        let created = error_of(create(&app, &cookie, with_token(url)).await).await;
        assert!(created.contains(expected), "{url}: {created}");
        assert!(!created.contains("hunter2"));
        let checked = app
            .post("/api/remote/check", Some(&cookie), json!({ "url": url }))
            .await;
        assert!(error_of(checked).await.contains(expected), "{url}");
    }
}

#[sqlx::test]
async fn an_address_that_turns_internal_later_is_not_connected_to(pool: PgPool) {
    let remote = FakeRemote::spawn(Behaviour::default()).await;
    let (app, cookie) = app(pool.clone(), |settings| {
        settings.network.allow_internal_addresses = false;
    })
    .await;
    let (_, id) = {
        let created = create(
            &app,
            &cookie,
            json!({ "type": "remote", "url": "http://1.1.1.1/mcp" }),
        )
        .await;
        assert_eq!(created.status(), StatusCode::CREATED);
        let created: Value = created.json().await.unwrap();
        ((), created["id"].as_i64().unwrap())
    };
    // Stands in for DNS that changed its answer after the check.
    let name = remote.url().replace("127.0.0.1", "localhost");
    sqlx::query("UPDATE instances SET enabled = true, custom = jsonb_set(custom, '{url}', $2) WHERE id = $1")
        .bind(id)
        .bind(json!(name))
        .execute(&pool)
        .await
        .unwrap();
    let token = connect(&app, &cookie, "mine").await.access_token;
    let response = app
        .mcp_post("mine", Some(&token), None, &initialize_message())
        .await;
    let message = read_json_rpc(response).await;
    assert_eq!(message["error"]["message"], "the server can't be reached");
    assert!(remote.seen().is_empty());
}

#[sqlx::test]
async fn the_hub_itself_is_refused(pool: PgPool) {
    let (app, cookie) = app(pool, |_| {}).await;
    let looped = create(
        &app,
        &cookie,
        json!({ "type": "remote", "url": "http://localhost:8080/mcp/mine" }),
    )
    .await;
    assert!(error_of(looped).await.contains("this hub"));
}

#[sqlx::test]
async fn the_login_method_is_detected(pool: PgPool) {
    let remote = FakeRemote::spawn(Behaviour::default()).await;
    let (app, cookie) = app(pool, |_| {}).await;
    type Change = fn(&mut Behaviour);
    let cases: [(Change, Value); 5] = [
        (|_| {}, json!("none")),
        (|b| b.oauth = true, json!("oauth")),
        (
            |b| {
                b.oauth = true;
                b.registration = false;
            },
            json!("token"),
        ),
        (
            |b| b.required_authorization = Some("x".to_owned()),
            json!("token"),
        ),
        (|b| b.forced_status = Some(500), Value::Null),
    ];
    for (change, expected) in cases {
        remote.change(|behaviour| {
            *behaviour = Behaviour::default();
            change(behaviour);
        });
        let response = app
            .post(
                "/api/remote/check",
                Some(&cookie),
                json!({ "url": remote.url() }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["auth"], expected);
    }
}

#[sqlx::test]
async fn each_setting_only_governs_its_own_kind(pool: PgPool) {
    let (app, cookie) = app(pool.clone(), |_| {}).await;
    let local = json!({ "mode": "stdio", "runtime": "bun", "package": "demo@1.0.0" });
    let refused = error_of(create(&app, &cookie, local).await).await;
    assert!(refused.contains("custom servers off"));

    let created = create(
        &app,
        &cookie,
        json!({ "type": "remote", "url": "http://1.1.1.1/mcp" }),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let flag = || async {
        sqlx::query_scalar::<_, Option<String>>("SELECT needs_attention FROM instances")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    db::instances::sync_custom_servers(&pool, false, true, true)
        .await
        .unwrap();
    assert_eq!(flag().await, None);
    db::instances::sync_custom_servers(&pool, true, false, true)
        .await
        .unwrap();
    assert_eq!(flag().await.as_deref(), Some("custom_disabled"));
    db::instances::sync_custom_servers(&pool, false, true, true)
        .await
        .unwrap();
    assert_eq!(flag().await, None);
}

#[sqlx::test]
async fn pasted_urls_need_the_operators_setting(pool: PgPool) {
    let (app, cookie) = app(pool, |settings| {
        settings.catalog.allow_custom_remotes = false;
        settings.catalog.allow_custom_servers = true;
    })
    .await;
    let created = create(&app, &cookie, with_token("https://example.com/mcp")).await;
    assert!(error_of(created).await.contains("by URL off"));
    let checked = app
        .post(
            "/api/remote/check",
            Some(&cookie),
            json!({ "url": "https://example.com/mcp" }),
        )
        .await;
    assert!(error_of(checked).await.contains("by URL off"));
}
