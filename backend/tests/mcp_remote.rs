use std::time::Duration;

use common::{
    McpApp, connect, initialize_message, read_json_rpc,
    remote::{Behaviour, FakeRemote, RefreshAnswer},
    tool_call, tool_text,
};
use futures::StreamExt;
use reqwest::{Method, Response, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

mod common;

fn token_catalog(remote: &FakeRemote) -> String {
    format!(
        r#"
        [[server]]
        id = "demo"
        type = "remote"
        url = "{}"
        headers = {{ Authorization = "Bearer {{TOKEN}}" }}

        [[server.env]]
        name = "TOKEN"
        required = true
        "#,
        remote.url()
    )
}

fn oauth_catalog(remote: &FakeRemote) -> String {
    format!(
        "[[server]]\nid = \"demo\"\ntype = \"remote\"\nauth = \"oauth\"\nurl = \"{}\"\n",
        remote.url()
    )
}

async fn spawn(pool: PgPool, catalog: &str) -> McpApp {
    McpApp::spawn(pool, catalog, |settings| {
        settings.rate_limits.remote_connect = 1000;
    })
    .await
}

/// A remote that takes a token, with an instance started and a client connected to the hub.
async fn with_token(pool: PgPool) -> (FakeRemote, McpApp, String, i64, String) {
    let remote = FakeRemote::spawn(Behaviour {
        required_authorization: Some("Bearer user-secret".to_owned()),
        ..Behaviour::default()
    })
    .await;
    let app = spawn(pool, &token_catalog(&remote)).await;
    let env = [("TOKEN", "user-secret")];
    let (cookie, id) = app.user_with_instance("alice", "demo", "demo", &env).await;
    let token = connect(&app, &cookie, "demo").await.access_token;
    (remote, app, cookie, id, token)
}

struct Connected {
    remote: FakeRemote,
    app: McpApp,
    cookie: String,
    id: i64,
    token: String,
}

/// The same with an OAuth login, made as the service's user `work`.
async fn with_oauth(pool: PgPool, behaviour: Behaviour) -> Connected {
    let remote = FakeRemote::spawn(Behaviour {
        oauth: true,
        ..behaviour
    })
    .await;
    let app = spawn(pool, &oauth_catalog(&remote)).await;
    let (cookie, id) = app.user_with_instance("alice", "demo", "demo", &[]).await;
    let connected = Connected {
        token: String::new(),
        remote,
        app,
        cookie,
        id,
    };
    assert_eq!(connected.log_in("work").await, "connected");
    assert_eq!(connected.start().await, StatusCode::NO_CONTENT);
    let token = connect(&connected.app, &connected.cookie, "demo")
        .await
        .access_token;
    Connected { token, ..connected }
}

impl Connected {
    async fn begin(&self) -> Response {
        begin(&self.app, &self.cookie, self.id).await
    }

    /// Connects through the login service and returns how the hub says it went.
    async fn log_in(&self, account: &str) -> String {
        let url = authorize_url(self.begin().await).await;
        let query = self.remote.approve(&url, account);
        callback(&self.app, &self.cookie, &query).await.1
    }

    async fn start(&self) -> StatusCode {
        let path = format!("/api/instances/{}/start", self.id);
        self.app
            .post(&path, Some(&self.cookie), json!({}))
            .await
            .status()
    }

    async fn instance(&self) -> Value {
        instance(&self.app, &self.cookie, self.id).await
    }

    /// Which account of the service a request acts as.
    async fn whoami(&self, session: &str) -> Value {
        let response = self
            .app
            .call_tool("demo", &self.token, session, "whoami", json!({}))
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        read_json_rpc(response).await
    }
}

async fn instance(app: &McpApp, cookie: &str, id: i64) -> Value {
    app.get(&format!("/api/instances/{id}"), Some(cookie))
        .await
        .json()
        .await
        .unwrap()
}

async fn begin(app: &McpApp, cookie: &str, id: i64) -> Response {
    app.post(
        &format!("/api/instances/{id}/connect"),
        Some(cookie),
        json!({}),
    )
    .await
}

async fn authorize_url(response: Response) -> String {
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    body["authorize_url"].as_str().unwrap().to_owned()
}

/// Follows the service's redirect, and returns the hub's path and result.
async fn callback(app: &McpApp, cookie: &str, query: &str) -> (String, String) {
    let response = app
        .get(&format!("/oauth/callback?{query}"), Some(cookie))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()["location"].to_str().unwrap();
    let (path, result) = location.split_once("?connection=").unwrap();
    (path.to_owned(), result.to_owned())
}

fn error_text(message: &Value) -> &str {
    message["error"]["message"].as_str().unwrap()
}

#[sqlx::test]
async fn a_session_works_and_only_the_users_token_reaches_the_server(pool: PgPool) {
    let (remote, app, cookie, id, token) = with_token(pool).await;
    let initialized = app
        .client()
        .post(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("accept", "application/json, text/event-stream")
        .header("cookie", "mcphub_session=not-for-you")
        .header("x-forwarded-for", "1.2.3.4")
        .body(initialize_message().to_string())
        .send()
        .await
        .unwrap();
    assert!(initialized.headers().get("set-cookie").is_none());
    let session = initialized.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let body = read_json_rpc(initialized).await;
    // Nothing is stripped: a relay can carry the server's questions back.
    assert!(body["result"]["clientCapabilities"]["elicitation"].is_object());

    let seen = remote.last_seen();
    assert_eq!(seen.headers["authorization"], "Bearer user-secret");
    assert!(!seen.headers.contains_key("cookie"));
    assert!(!seen.headers.contains_key("x-forwarded-for"));
    assert!(!format!("{seen:?}").contains(&token));

    let echoed = app
        .call_tool("demo", &token, &session, "echo", json!({ "a": 1 }))
        .await;
    assert_eq!(tool_text(&read_json_rpc(echoed).await), r#"{"a":1}"#);

    let status: Value = app
        .get(&format!("/api/instances/{id}/status"), Some(&cookie))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(status["type"], "remote");
    assert_eq!(status["live_processes"], 0);

    let deleted = app
        .client()
        .delete(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("mcp-session-id", &session)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    let gone = app
        .call_tool("demo", &token, &session, "echo", json!({}))
        .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn a_session_id_the_hub_never_saw_is_not_forwarded(pool: PgPool) {
    let (remote, app, _, _, token) = with_token(pool).await;
    let before = remote.seen().len();
    let response = app
        .call_tool("demo", &token, "remote-session-99", "echo", json!({}))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(remote.seen().len(), before);
}

#[sqlx::test]
async fn the_sessionless_spec_passes_through(pool: PgPool) {
    let (remote, app, _, _, token) = with_token(pool).await;
    remote.change(|behaviour| behaviour.modern = true);
    let call = |method_header: &'static str| {
        app.client()
            .post(format!("{}/mcp/demo", app.address))
            .bearer_auth(&token)
            .header("mcp-protocol-version", "2026-07-28")
            .header("mcp-method", method_header)
            .header("mcp-name", "echo")
            .header("mcp-param-region", "eu")
            .header("x-other", "dropped")
            .body(tool_call("echo", json!({})).to_string())
            .send()
    };
    let response = call("tools/call").await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let seen = remote.last_seen();
    assert_eq!(seen.headers["mcp-protocol-version"], "2026-07-28");
    assert_eq!(seen.headers["mcp-name"], "echo");
    assert_eq!(seen.headers["mcp-param-region"], "eu");
    assert!(!seen.headers.contains_key("x-other"));

    // Clients tell the spec version by these, so they arrive as the server sent them.
    let mismatch = call("tools/list").await.unwrap();
    assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);
    assert_eq!(read_json_rpc(mismatch).await["error"]["code"], -32020);
    let get = app
        .client()
        .get(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(get.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[sqlx::test]
async fn disabled_tools_are_hidden_everywhere_and_blocked(pool: PgPool) {
    let (remote, app, cookie, id, token) = with_token(pool).await;
    let disabled = app
        .send_json(
            Method::PATCH,
            &format!("/api/instances/{id}"),
            Some(&cookie),
            json!({ "disabled_tools": ["danger"] }),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    let (session, _) = app.initialize("demo", &token).await;
    let list = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" });

    for as_events in [false, true] {
        remote.change(|behaviour| behaviour.tool_list_as_events = as_events);
        let response = app
            .mcp_post("demo", Some(&token), Some(&session), &list)
            .await;
        let text = response.text().await.unwrap();
        assert!(text.contains("echo"), "{text}");
        assert!(!text.contains("danger"), "{text}");
    }

    let mut stream = app
        .client()
        .get(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("accept", "text/event-stream")
        .header("mcp-session-id", &session)
        .send()
        .await
        .unwrap()
        .bytes_stream();
    let first = stream.next().await.unwrap().unwrap();
    let text = String::from_utf8(first.to_vec()).unwrap();
    assert!(text.starts_with("id: 7\ndata: \n\n"), "{text}");
    assert!(text.contains("echo") && !text.contains("danger"), "{text}");

    // The header names an allowed tool, the body a blocked one.
    let before = remote.seen().len();
    let blocked = app
        .client()
        .post(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("mcp-session-id", &session)
        .header("mcp-name", "echo")
        .body(tool_call("danger", json!({})).to_string())
        .send()
        .await
        .unwrap();
    let message = read_json_rpc(blocked).await;
    assert_eq!(error_text(&message), "tool disabled by MCP Hub");
    assert_eq!(remote.seen().len(), before);

    let tools: Value = app
        .get(&format!("/api/instances/{id}/tools"), Some(&cookie))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(tools.as_array().unwrap().len(), 3);
}

#[sqlx::test]
async fn failures_become_errors_the_client_can_show(pool: PgPool) {
    let (remote, app, _, _, token) = with_token(pool).await;
    let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    for (status, expected) in [
        (401, "refused the credentials"),
        (403, "refused the credentials"),
        (307, "redirect"),
    ] {
        remote.change(|behaviour| behaviour.forced_status = Some(status));
        let response = app
            .mcp_post("demo", Some(&token), None, &initialize_message())
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("location").is_none());
        let message = read_json_rpc(response).await;
        assert!(error_text(&message).contains(expected), "{message}");

        let unanswerable = app
            .mcp_post("demo", Some(&token), None, &notification)
            .await;
        assert_eq!(unanswerable.status(), StatusCode::BAD_GATEWAY);
    }

    remote.change(|behaviour| behaviour.forced_status = Some(503));
    let passed_on = app
        .mcp_post("demo", Some(&token), None, &initialize_message())
        .await;
    assert_eq!(passed_on.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test]
async fn a_server_that_is_down_is_an_error_and_not_a_lost_session(pool: PgPool) {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let catalog = format!(
        "[[server]]\nid = \"demo\"\ntype = \"remote\"\nurl = \"http://127.0.0.1:{port}/mcp\"\n"
    );
    let app = spawn(pool, &catalog).await;
    let (cookie, _) = app.user_with_instance("alice", "demo", "demo", &[]).await;
    let token = connect(&app, &cookie, "demo").await.access_token;
    let response = app
        .mcp_post("demo", Some(&token), None, &initialize_message())
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let message = read_json_rpc(response).await;
    assert_eq!(error_text(&message), "the server can't be reached");
}

#[sqlx::test]
async fn stopping_ends_open_streams_and_sessions(pool: PgPool) {
    let (remote, app, cookie, id, token) = with_token(pool).await;
    let (session, _) = app.initialize("demo", &token).await;
    let mut stream = app
        .client()
        .get(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("accept", "text/event-stream")
        .header("mcp-session-id", &session)
        .send()
        .await
        .unwrap()
        .bytes_stream();
    stream.next().await.unwrap().unwrap();
    assert_eq!(remote.open_streams(), 1);

    for action in ["stop", "start"] {
        let response = app
            .post(
                &format!("/api/instances/{id}/{action}"),
                Some(&cookie),
                json!({}),
            )
            .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    let end = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("the stream should end");
    assert!(end.is_none());
    let old_session = app
        .call_tool("demo", &token, &session, "echo", json!({}))
        .await;
    assert_eq!(old_session.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn another_users_instance_looks_missing(pool: PgPool) {
    let (remote, app, _, _, token) = with_token(pool).await;
    let env = [("TOKEN", "bobs-secret")];
    let (bob, _) = app.user_with_instance("bob", "other", "demo", &env).await;
    let bobs_token = connect(&app, &bob, "other").await.access_token;
    let (session, _) = app.initialize("demo", &token).await;
    let before = remote.seen().len();

    let wrong_slug = app
        .call_tool("demo", &bobs_token, &session, "echo", json!({}))
        .await;
    assert_eq!(wrong_slug.status(), StatusCode::UNAUTHORIZED);
    let wrong_session = app
        .call_tool("other", &bobs_token, &session, "echo", json!({}))
        .await;
    assert_eq!(wrong_session.status(), StatusCode::NOT_FOUND);
    assert_eq!(remote.seen().len(), before);
}

#[sqlx::test]
async fn a_missing_value_is_reported_before_anything_is_sent(pool: PgPool) {
    let (remote, app, cookie, id, token) = with_token(pool).await;
    let removed = app
        .send_json(
            Method::DELETE,
            &format!("/api/instances/{id}/env/TOKEN"),
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    let before = remote.seen().len();
    let response = app
        .mcp_post("demo", Some(&token), None, &initialize_message())
        .await;
    let message = read_json_rpc(response).await;
    assert!(error_text(&message).ends_with("values: TOKEN"), "{message}");
    assert_eq!(remote.seen().len(), before);
}

#[sqlx::test]
async fn an_oauth_login_connects_the_instance(pool: PgPool) {
    let remote = FakeRemote::spawn(Behaviour {
        oauth: true,
        ..Behaviour::default()
    })
    .await;
    let app = spawn(pool.clone(), &oauth_catalog(&remote)).await;
    let (cookie, id) = app.user_with_instance("alice", "demo", "demo", &[]).await;

    let described = instance(&app, &cookie, id).await;
    assert_eq!(described["type"], "remote");
    assert_eq!(described["remote_url"], remote.url());
    assert_eq!(described["auth"], "oauth");
    assert!(described["package"].is_null());
    assert_eq!(
        described["profiles"][0]["connection"]["state"],
        "not_connected"
    );
    // Helper's start came before connecting, so it was refused.
    assert_eq!(described["enabled"], false);
    let start = app
        .post(
            &format!("/api/instances/{id}/start"),
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(start.status(), StatusCode::CONFLICT);

    let url = authorize_url(begin(&app, &cookie, id).await).await;
    let parsed = url::Url::parse(&url).unwrap();
    let query: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
    assert_eq!(query["theme"], "dark");
    assert_eq!(query["resource"], remote.url());
    assert_eq!(query["scope"], "read write offline_access");
    assert_eq!(
        query["redirect_uri"],
        "http://localhost:8080/oauth/callback"
    );

    let answer = remote.approve(&url, "work");
    let (path, result) = callback(&app, &cookie, &answer).await;
    assert_eq!(
        (path, result.as_str()),
        (format!("/instances/{id}"), "connected")
    );
    let described = instance(&app, &cookie, id).await;
    assert_eq!(described["profiles"][0]["connection"]["state"], "connected");
    assert_eq!(
        described["profiles"][0]["connection"]["issuer"],
        remote.origin
    );
    assert!(!described.to_string().contains("service-"), "{described}");

    // It worked once and never again.
    let replayed = callback(&app, &cookie, &answer).await;
    assert_eq!(replayed, ("/instances".to_owned(), "expired".to_owned()));

    let stored: Vec<(Vec<u8>,)> = sqlx::query_as("SELECT sealed FROM instance_connections")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert!(!String::from_utf8_lossy(&stored[0].0).contains("service-"));
    let events: Vec<(String,)> = sqlx::query_as("SELECT event FROM audit_events")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(events.iter().any(|(event,)| event == "connected"));
}

#[sqlx::test]
async fn requests_act_as_the_connected_account(pool: PgPool) {
    let connected = with_oauth(pool, Behaviour::default()).await;
    let (session, _) = connected.app.initialize("demo", &connected.token).await;
    assert_eq!(tool_text(&connected.whoami(&session).await), "work");
    let sent = &connected.remote.last_seen().headers["authorization"];
    assert!(sent.starts_with("Bearer service-access-"));

    // Reconnecting as another account replaces the login, and ends the old one's sessions.
    assert_eq!(connected.log_in("personal").await, "connected");
    let old = connected
        .app
        .call_tool("demo", &connected.token, &session, "whoami", json!({}))
        .await;
    assert_eq!(old.status(), StatusCode::NOT_FOUND);
    let (session, _) = connected.app.initialize("demo", &connected.token).await;
    assert_eq!(tool_text(&connected.whoami(&session).await), "personal");
}

#[sqlx::test]
async fn services_that_want_a_client_secret_get_it(pool: PgPool) {
    let connected = with_oauth(
        pool,
        Behaviour {
            auth_methods: json!(["client_secret_post", "client_secret_basic"]),
            ..Behaviour::default()
        },
    )
    .await;
    let (form, authorization) = connected.remote.token_requests().pop().unwrap();
    assert_eq!(form["client_secret"], "client secret/1");
    assert!(authorization.is_none());

    connected
        .remote
        .change(|behaviour| behaviour.auth_methods = json!(["client_secret_basic"]));
    assert_eq!(connected.log_in("work").await, "connected");
    let (form, authorization) = connected.remote.token_requests().pop().unwrap();
    assert!(!form.contains_key("client_secret"));
    assert!(authorization.unwrap().starts_with("Basic "));
}

#[sqlx::test]
async fn only_the_user_who_started_a_login_can_finish_it(pool: PgPool) {
    let connected = with_oauth(pool, Behaviour::default()).await;
    let (app, remote) = (&connected.app, &connected.remote);
    let (bob, _) = app.user_with_instance("bob", "demo", "demo", &[]).await;

    let url = authorize_url(connected.begin().await).await;
    let query = remote.approve(&url, "other");
    let unknown = ("/instances".to_owned(), "expired".to_owned());
    assert_eq!(callback(app, &bob, &query).await, unknown);
    assert_eq!(
        callback(app, "mcphub_session=nothing", &query).await,
        unknown
    );
    assert_eq!(
        callback(app, &connected.cookie, "state=x&code=y").await,
        unknown
    );
    // Failing as someone else didn't use it up.
    assert_eq!(
        callback(app, &connected.cookie, &query).await.1,
        "connected"
    );

    let foreign = begin(app, &bob, connected.id).await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn an_answer_from_the_wrong_service_is_refused(pool: PgPool) {
    let connected = with_oauth(pool, Behaviour::default()).await;
    let exchanges = connected.remote.token_requests().len();
    for change in [
        |query: String| query.replace("iss=", "iss=http%3A%2F%2Fevil.example&was="),
        |query: String| query.replace("iss=", "was="),
        |query: String| format!("{}&error=access_denied", query.replace("iss=", "was=")),
    ] {
        let url = authorize_url(connected.begin().await).await;
        let query = change(connected.remote.approve(&url, "work"));
        let (_, result) = callback(&connected.app, &connected.cookie, &query).await;
        assert_eq!(result, "failed", "{query}");
    }
    assert_eq!(connected.remote.token_requests().len(), exchanges);

    let url = authorize_url(connected.begin().await).await;
    let query = connected.remote.approve(&url, "work");
    let denied = format!("{query}&error=access_denied");
    let (_, result) = callback(&connected.app, &connected.cookie, &denied).await;
    assert_eq!(result, "denied");
    // The old connection survived all of that.
    assert_eq!(
        connected.instance().await["profiles"][0]["connection"]["state"],
        "connected"
    );
}

#[sqlx::test]
async fn services_the_hub_cannot_trust_are_refused(pool: PgPool) {
    let connected = with_oauth(pool, Behaviour::default()).await;
    type Change = fn(&mut Behaviour);
    let cases: [(Change, &str); 6] = [
        (|b| b.pkce = false, "PKCE"),
        (|b| b.registration = false, "access token"),
        (|b| b.refuses_redirect = true, "this hub's address"),
        (
            |b| b.issuer = Some("https://other.example".to_owned()),
            "doesn't offer a login",
        ),
        (
            |b| b.resource = Some("https://other.example/mcp".to_owned()),
            "doesn't offer a login",
        ),
        (|b| b.oauth = false, "doesn't offer a login"),
    ];
    for (change, expected) in cases {
        connected.remote.change(|behaviour| {
            *behaviour = Behaviour {
                oauth: true,
                ..Behaviour::default()
            };
            change(behaviour);
        });
        let response = connected.begin().await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let text = response.text().await.unwrap();
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[sqlx::test]
async fn an_expiring_token_is_refreshed_once_for_everyone_waiting(pool: PgPool) {
    let connected = with_oauth(
        pool,
        Behaviour {
            token_lifetime_secs: 30,
            refresh_delay: Duration::from_millis(200),
            ..Behaviour::default()
        },
    )
    .await;
    connected
        .remote
        .change(|behaviour| behaviour.token_lifetime_secs = 3600);
    let initialize = || {
        connected
            .app
            .mcp_post("demo", Some(&connected.token), None, &INITIALIZE)
    };
    static INITIALIZE: std::sync::LazyLock<Value> = std::sync::LazyLock::new(initialize_message);
    let responses = tokio::join!(initialize(), initialize(), initialize(), initialize());
    for response in [responses.0, responses.1, responses.2, responses.3] {
        assert!(read_json_rpc(response).await["result"].is_object());
    }
    assert_eq!(connected.remote.refresh_count(), 1);
}

#[sqlx::test]
async fn a_refused_token_is_refreshed_and_the_request_repeated(pool: PgPool) {
    let connected = with_oauth(pool, Behaviour::default()).await;
    let (session, _) = connected.app.initialize("demo", &connected.token).await;
    for _ in 0..2 {
        connected.remote.revoke_access_tokens();
        assert_eq!(tool_text(&connected.whoami(&session).await), "work");
    }
    assert_eq!(connected.remote.refresh_count(), 2);
    assert!(connected.instance().await["needs_attention"].is_null());
}

#[sqlx::test]
async fn a_refresh_is_kept_even_if_the_client_hangs_up(pool: PgPool) {
    let connected = with_oauth(
        pool,
        Behaviour {
            refresh_delay: Duration::from_millis(400),
            ..Behaviour::default()
        },
    )
    .await;
    let (session, _) = connected.app.initialize("demo", &connected.token).await;
    connected.remote.revoke_access_tokens();
    let hung_up = tokio::time::timeout(
        Duration::from_millis(200),
        connected
            .app
            .call_tool("demo", &connected.token, &session, "whoami", json!({})),
    )
    .await;
    assert!(hung_up.is_err());
    assert_eq!(connected.remote.refresh_count(), 1);
    assert_eq!(tool_text(&connected.whoami(&session).await), "work");
    assert_eq!(connected.remote.refresh_count(), 1);
}

#[sqlx::test]
async fn a_rejected_refresh_asks_to_reconnect(pool: PgPool) {
    let connected = with_oauth(pool, Behaviour::default()).await;
    let (session, _) = connected.app.initialize("demo", &connected.token).await;
    connected.remote.revoke_access_tokens();

    // A service that is only down doesn't end the connection.
    connected
        .remote
        .change(|behaviour| behaviour.refresh = RefreshAnswer::Down);
    let message = connected.whoami(&session).await;
    assert!(error_text(&message).contains("try again later"));
    assert!(connected.instance().await["needs_attention"].is_null());

    connected
        .remote
        .change(|behaviour| behaviour.refresh = RefreshAnswer::Rejected);
    let message = connected.whoami(&session).await;
    let page = format!("http://localhost:8080/instances/{}", connected.id);
    assert!(error_text(&message).ends_with(&page), "{message}");
    assert!(!message.to_string().contains("service text"));

    let described = connected.instance().await;
    assert_eq!(described["needs_attention"], "reconnect_required");
    assert_eq!(
        described["profiles"][0]["connection"]["state"],
        "reconnect_required"
    );
    assert_eq!(described["enabled"], true);

    // Nothing is sent until the user reconnects, which clears the flag.
    let before = connected.remote.seen().len();
    connected.whoami(&session).await;
    assert_eq!(connected.remote.seen().len(), before);
    connected
        .remote
        .change(|behaviour| behaviour.refresh = RefreshAnswer::Works);
    assert_eq!(connected.log_in("work").await, "connected");
    assert!(connected.instance().await["needs_attention"].is_null());
    let (session, _) = connected.app.initialize("demo", &connected.token).await;
    assert_eq!(tool_text(&connected.whoami(&session).await), "work");
}

#[sqlx::test]
async fn without_a_refresh_token_a_refusal_ends_the_connection(pool: PgPool) {
    let connected = with_oauth(
        pool,
        Behaviour {
            gives_refresh_token: false,
            token_lifetime_secs: 30,
            ..Behaviour::default()
        },
    )
    .await;
    let (session, _) = connected.app.initialize("demo", &connected.token).await;
    assert_eq!(tool_text(&connected.whoami(&session).await), "work");
    connected.remote.revoke_access_tokens();
    let message = connected.whoami(&session).await;
    assert!(error_text(&message).contains("expired"));
    assert_eq!(connected.remote.refresh_count(), 0);
    assert_eq!(
        connected.instance().await["needs_attention"],
        "reconnect_required"
    );
}

#[sqlx::test]
async fn tokens_are_never_sent_to_a_changed_address(pool: PgPool) {
    let connected = with_oauth(pool.clone(), Behaviour::default()).await;
    sqlx::query("UPDATE instance_connections SET server_url = 'https://old.example/mcp'")
        .execute(&pool)
        .await
        .unwrap();
    let before = connected.remote.seen().len();
    let response = connected
        .app
        .mcp_post("demo", Some(&connected.token), None, &initialize_message())
        .await;
    assert!(error_text(&read_json_rpc(response).await).contains("reconnect it"));
    assert_eq!(connected.remote.seen().len(), before);
    let described = connected.instance().await;
    assert_eq!(
        described["profiles"][0]["connection"]["state"],
        "reconnect_required"
    );
    assert_eq!(described["needs_attention"], "reconnect_required");
}

#[sqlx::test]
async fn disconnecting_forgets_the_tokens_and_stops_the_instance(pool: PgPool) {
    let connected = with_oauth(pool.clone(), Behaviour::default()).await;
    let path = format!("/api/instances/{}/connection", connected.id);
    let disconnect = || {
        connected
            .app
            .send_json(Method::DELETE, &path, Some(&connected.cookie), json!({}))
    };
    assert_eq!(disconnect().await.status(), StatusCode::NO_CONTENT);
    let described = connected.instance().await;
    assert_eq!(
        described["profiles"][0]["connection"]["state"],
        "not_connected"
    );
    assert_eq!(described["enabled"], false);
    assert_eq!(connected.start().await, StatusCode::CONFLICT);
    assert_eq!(disconnect().await.status(), StatusCode::NOT_FOUND);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM instance_connections")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test]
async fn a_password_reset_deletes_connections(pool: PgPool) {
    let connected = with_oauth(pool.clone(), Behaviour::default()).await;
    connected.begin().await;
    let params = connected.app.state.config.settings.password_kdf.params();
    mcp_hub::cli::reset_password(&pool, "alice", params)
        .await
        .unwrap();
    for table in ["instance_connections", "connection_attempts"] {
        let left: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(left, 0, "{table}");
    }
}
