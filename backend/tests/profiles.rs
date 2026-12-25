use std::collections::HashMap;

use common::{
    McpApp, connect, read_json_rpc,
    remote::{Behaviour, FakeRemote, RefreshAnswer},
    tool_call, tool_text,
};
use mcp_hub::crypto::{self, WrapKind};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

mod common;

fn oauth_catalog(remote: &FakeRemote) -> String {
    format!(
        "[[server]]\nid = \"demo\"\ntype = \"remote\"\nauth = \"oauth\"\nurl = \"{}\"\n",
        remote.url()
    )
}

const LOCAL_CATALOG: &str = r#"
[[server]]
id = "stdio-demo"
mode = "stdio"
runtime = "bun"
package = "demo@1.0.0"

[[server.env]]
name = "TOKEN"
required = true

[[server.env]]
name = "HOST"
secret = false

[[server]]
id = "http-demo"
mode = "http"
runtime = "bun"
package = "demo@1.0.0"

[server.http]
port_env = "FAKE_HTTP_PORT"
path = "/mcp"
headers = { X-Account = "{TOKEN}" }

[[server.env]]
name = "TOKEN"
required = true
"#;

async fn spawn(pool: PgPool, catalog: &str) -> McpApp {
    McpApp::spawn(pool, catalog, |settings| {
        settings.rate_limits.remote_connect = 1000;
    })
    .await
}

async fn instance(app: &McpApp, cookie: &str, id: i64) -> Value {
    app.get(&format!("/api/instances/{id}"), Some(cookie))
        .await
        .json()
        .await
        .unwrap()
}

async fn add_profile(app: &McpApp, cookie: &str, id: i64, label: &str) -> reqwest::Response {
    app.post(
        &format!("/api/instances/{id}/profiles"),
        Some(cookie),
        json!({ "label": label }),
    )
    .await
}

async fn rename_profile(
    app: &McpApp,
    cookie: &str,
    id: i64,
    profile_id: i64,
    label: &str,
) -> reqwest::Response {
    app.send_json(
        Method::PATCH,
        &format!("/api/instances/{id}/profiles/{profile_id}"),
        Some(cookie),
        json!({ "label": label }),
    )
    .await
}

async fn delete_profile(app: &McpApp, cookie: &str, id: i64, profile_id: i64) -> reqwest::Response {
    app.send_json(
        Method::DELETE,
        &format!("/api/instances/{id}/profiles/{profile_id}"),
        Some(cookie),
        json!({}),
    )
    .await
}

async fn connect_profile(
    app: &McpApp,
    remote: &FakeRemote,
    cookie: &str,
    id: i64,
    profile_id: i64,
    account: &str,
) {
    let response = app
        .post(
            &format!("/api/instances/{id}/connect?profile={profile_id}"),
            Some(cookie),
            json!({}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let url = response.json::<Value>().await.unwrap()["authorize_url"]
        .as_str()
        .unwrap()
        .to_owned();
    let query = remote.approve(&url, account);
    let callback = app
        .get(&format!("/oauth/callback?{query}"), Some(cookie))
        .await;
    assert!(callback.status().is_redirection());
    let location = callback.headers()["location"].to_str().unwrap();
    assert!(location.ends_with("?connection=connected"), "{location}");
}

#[sqlx::test]
async fn profile_crud_validation_limits_and_isolation(pool: PgPool) {
    let app = spawn(pool, LOCAL_CATALOG).await;
    let (alice, id) = app
        .user_with_instance("alice", "demo", "stdio-demo", &[])
        .await;
    let (bob, bob_id) = app
        .user_with_instance("bob", "demo", "stdio-demo", &[])
        .await;

    let described = instance(&app, &alice, id).await;
    assert_eq!(described["profiles"].as_array().unwrap().len(), 1);
    assert_eq!(described["profiles"][0]["label"], "Default");
    assert!(described["fallback_profile_id"].is_null());
    let default_id = described["profiles"][0]["id"].as_i64().unwrap();

    // Last profile cannot be deleted.
    assert_eq!(
        delete_profile(&app, &alice, id, default_id).await.status(),
        StatusCode::CONFLICT
    );

    // Invalid labels are rejected.
    for bad in ["", "   ", "a\nb", "a\0b", &"x".repeat(41)] {
        assert_eq!(
            add_profile(&app, &alice, id, bad).await.status(),
            StatusCode::BAD_REQUEST,
            "label={bad:?}"
        );
    }

    // Trimming works, and duplicates are rejected ignoring case.
    let work_resp = add_profile(&app, &alice, id, "  Work  ").await;
    assert_eq!(work_resp.status(), StatusCode::CREATED);
    let work: Value = work_resp.json().await.unwrap();
    assert_eq!(work["label"], "Work");
    let work_id = work["id"].as_i64().unwrap();

    assert_eq!(
        add_profile(&app, &alice, id, "work").await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        rename_profile(&app, &alice, id, default_id, "WORK")
            .await
            .status(),
        StatusCode::CONFLICT
    );

    // Rename succeeds and updates the label.
    let renamed = rename_profile(&app, &alice, id, default_id, "Personal").await;
    assert_eq!(renamed.status(), StatusCode::OK);
    assert_eq!(renamed.json::<Value>().await.unwrap()["label"], "Personal");

    // Another user cannot touch Alice's profiles or pass her profile id on their instance.
    assert_eq!(
        add_profile(&app, &bob, id, "Evil").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        rename_profile(&app, &bob, id, work_id, "Evil")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        delete_profile(&app, &bob, id, work_id).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.send_json(
            Method::PUT,
            &format!("/api/instances/{bob_id}/env/TOKEN?profile={work_id}"),
            Some(&bob),
            json!({ "value": "stolen" }),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Setting fallback to a foreign profile is rejected; valid id and null both work.
    let bob_profile_id = instance(&app, &bob, bob_id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        app.send_json(
            Method::PATCH,
            &format!("/api/instances/{id}"),
            Some(&alice),
            json!({ "fallback_profile_id": bob_profile_id }),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let set_fb = app
        .send_json(
            Method::PATCH,
            &format!("/api/instances/{id}"),
            Some(&alice),
            json!({ "fallback_profile_id": work_id }),
        )
        .await;
    assert_eq!(set_fb.status(), StatusCode::OK);
    assert_eq!(
        set_fb.json::<Value>().await.unwrap()["fallback_profile_id"],
        work_id
    );

    // Deleting the fallback profile clears fallback_profile_id via ON DELETE SET NULL.
    assert_eq!(
        delete_profile(&app, &alice, id, work_id).await.status(),
        StatusCode::NO_CONTENT
    );
    assert!(instance(&app, &alice, id).await["fallback_profile_id"].is_null());

    // Cap at 10 profiles per instance.
    for index in 2..=10 {
        let resp = add_profile(&app, &alice, id, &format!("Profile {index}")).await;
        assert_eq!(resp.status(), StatusCode::CREATED, "index={index}");
    }
    assert_eq!(
        add_profile(&app, &alice, id, "Profile 11").await.status(),
        StatusCode::CONFLICT
    );
}

#[sqlx::test]
async fn start_needs_one_complete_profile_and_disconnect_keeps_instance_on_if_another_is_connected(
    pool: PgPool,
) {
    let remote = FakeRemote::spawn(Behaviour {
        oauth: true,
        ..Behaviour::default()
    })
    .await;
    let app = spawn(pool, &oauth_catalog(&remote)).await;
    let (alice, id) = app.user_with_instance("alice", "demo", "demo", &[]).await;
    let p1 = instance(&app, &alice, id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();
    let p2 = add_profile(&app, &alice, id, "Work")
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    // Neither connected -> start fails.
    assert_eq!(
        app.post(
            &format!("/api/instances/{id}/start"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::CONFLICT
    );

    // Connect only p2 -> start succeeds!
    connect_profile(&app, &remote, &alice, id, p2, "work").await;
    assert_eq!(
        app.post(
            &format!("/api/instances/{id}/start"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    // Connect p1 as well, then disconnect p2 -> instance stays enabled.
    connect_profile(&app, &remote, &alice, id, p1, "personal").await;
    assert_eq!(
        app.send_json(
            Method::DELETE,
            &format!("/api/instances/{id}/connection?profile={p2}"),
            Some(&alice),
            json!({}),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let described = instance(&app, &alice, id).await;
    assert_eq!(described["enabled"], true);
    assert_eq!(described["profiles"][0]["connection"]["state"], "connected");
    assert_eq!(
        described["profiles"][1]["connection"]["state"],
        "not_connected"
    );

    // Disconnect the last connected profile -> instance turns off.
    assert_eq!(
        app.send_json(
            Method::DELETE,
            &format!("/api/instances/{id}/connection?profile={p1}"),
            Some(&alice),
            json!({}),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(instance(&app, &alice, id).await["enabled"], false);
}

#[sqlx::test]
async fn multi_profile_remote_merges_tools_routes_calls_and_manages_sessions(pool: PgPool) {
    let mut extra_tools = HashMap::new();
    extra_tools.insert(
        "work".to_owned(),
        vec![json!({
            "name": "deploy",
            "description": "Work-only deploy",
            "inputSchema": { "type": "object", "properties": { "env": { "type": "string" } } }
        })],
    );
    let remote = FakeRemote::spawn(Behaviour {
        oauth: true,
        extra_tools,
        paginated_tools: true,
        ..Behaviour::default()
    })
    .await;
    let app = spawn(pool.clone(), &oauth_catalog(&remote)).await;
    let (alice, id) = app.user_with_instance("alice", "demo", "demo", &[]).await;

    let work_id = instance(&app, &alice, id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();
    rename_profile(&app, &alice, id, work_id, "Work").await;
    let personal_id = add_profile(&app, &alice, id, "Personal")
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let offline_id = add_profile(&app, &alice, id, "Staging")
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert!(offline_id > personal_id);

    // Leave Staging disconnected so we test partial failure in tools/list.
    // Connect Personal first, leave Work disconnected initially to test initialize fallback.
    connect_profile(&app, &remote, &alice, id, personal_id, "personal").await;
    assert_eq!(
        app.post(
            &format!("/api/instances/{id}/start"),
            Some(&alice),
            json!({})
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    let token = connect(&app, &alice, "demo").await.access_token;

    // Initialize skips disconnected Work and succeeds via Personal.
    let (session, init_body) = app.initialize("demo", &token).await;
    assert!(!session.starts_with("remote-session"));
    assert_eq!(
        init_body["result"]["capabilities"],
        json!({ "tools": { "listChanged": true } })
    );
    // Client capabilities were stripped.
    assert_eq!(
        init_body["result"]["clientCapabilities"],
        json!({ "experimental": {} })
    );

    // Now connect Work (which stops the instance) and re-initialize with both Work & Personal connected.
    connect_profile(&app, &remote, &alice, id, work_id, "work").await;
    let stale = app
        .mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        )
        .await;
    assert_eq!(stale.status(), StatusCode::NOT_FOUND);

    let (session, _) = app.initialize("demo", &token).await;

    // notifications/initialized gets 202, ping is answered by hub, resources/list gets -32601, GET gets 405.
    let notif = app
        .mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
    assert_eq!(notif.status(), StatusCode::ACCEPTED);

    let ping = read_json_rpc(
        app.mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
        )
        .await,
    )
    .await;
    assert_eq!(ping["result"], json!({}));

    let resources = read_json_rpc(
        app.mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
        )
        .await,
    )
    .await;
    assert_eq!(resources["error"]["code"], -32601);

    let get_resp = app
        .client()
        .get(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("accept", "text/event-stream")
        .header("mcp-session-id", &session)
        .send()
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::METHOD_NOT_ALLOWED);

    // Disable `danger` to verify filtering applies once on the merged list.
    app.send_json(
        Method::PATCH,
        &format!("/api/instances/{id}"),
        Some(&alice),
        json!({ "disabled_tools": ["danger"] }),
    )
    .await;

    // tools/list merges paginated results, omits nextCursor, rewrites cacheScope to private,
    // restricts deploy enum to ["Work"], and names failed Staging in description.
    let list_resp = read_json_rpc(
        app.mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" }),
        )
        .await,
    )
    .await;
    assert!(list_resp["result"].get("nextCursor").is_none());
    assert_eq!(list_resp["result"]["cacheScope"], "private");
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["echo", "whoami", "deploy"]);

    let echo = &tools[0];
    assert_eq!(
        echo["inputSchema"]["properties"]["hub_profile"]["enum"],
        json!(["Work", "Personal"])
    );
    assert!(
        echo["inputSchema"]["properties"]["hub_profile"]["description"]
            .as_str()
            .unwrap()
            .contains("Staging")
    );
    assert_eq!(echo["inputSchema"]["required"], json!(["hub_profile"]));

    let deploy = &tools[2];
    assert_eq!(
        deploy["inputSchema"]["properties"]["hub_profile"]["enum"],
        json!(["Work"])
    );

    // Unfiltered tools were recorded for the UI.
    let ui_tools: Value = app
        .get(&format!("/api/instances/{id}/tools"), Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    let ui_names: Vec<&str> = ui_tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(ui_names.contains(&"deploy") && ui_names.contains(&"danger"));

    // Missing or unknown hub_profile gives a tool error (isError: true) and forwards nothing.
    let seen_before = remote.seen().len();
    for args in [json!({}), json!({ "hub_profile": "Unknown" })] {
        let missing = read_json_rpc(
            app.call_tool("demo", &token, &session, "whoami", args)
                .await,
        )
        .await;
        assert_eq!(missing["result"]["isError"], true);
        assert!(tool_text(&missing).contains("Choose a profile: Work, Personal, Staging"));
    }
    assert_eq!(remote.seen().len(), seen_before);

    // Valid calls route to each profile, strip hub_profile from arguments, and hide upstream session id.
    let work_call = app
        .call_tool(
            "demo",
            &token,
            &session,
            "whoami",
            json!({ "hub_profile": "Work" }),
        )
        .await;
    assert!(work_call.headers().get("mcp-session-id").is_none());
    assert_eq!(tool_text(&read_json_rpc(work_call).await), "work");

    let echo_call = app
        .call_tool(
            "demo",
            &token,
            &session,
            "echo",
            json!({ "hub_profile": "Personal", "msg": "hi" }),
        )
        .await;
    let echoed: Value = serde_json::from_str(tool_text(&read_json_rpc(echo_call).await)).unwrap();
    assert_eq!(echoed, json!({ "msg": "hi" }));

    // Audit recorded tool + profile, never arguments.
    let details: Vec<(Option<Value>,)> =
        sqlx::query_as("SELECT detail FROM audit_events WHERE event = 'tool_call'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        details
            .iter()
            .any(|(d,)| d.as_ref().is_some_and(|v| v["tool"] == "echo"
                && v["profile"] == "Personal"
                && v.get("msg").is_none()))
    );

    // A 404 from one profile ends the hub client session.
    remote.change(|b| b.expire_account = Some("personal".to_owned()));
    let expired = app
        .call_tool(
            "demo",
            &token,
            &session,
            "whoami",
            json!({ "hub_profile": "Personal" }),
        )
        .await;
    assert_eq!(expired.status(), StatusCode::NOT_FOUND);
    remote.change(|b| b.expire_account = None);
    let after = app
        .mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }),
        )
        .await;
    assert_eq!(after.status(), StatusCode::NOT_FOUND);

    // Set fallback to Work -> hub_profile becomes optional and omitted calls go to Work.
    app.send_json(
        Method::PATCH,
        &format!("/api/instances/{id}"),
        Some(&alice),
        json!({ "fallback_profile_id": work_id }),
    )
    .await;
    let (session, _) = app.initialize("demo", &token).await;
    let list_with_fb = read_json_rpc(
        app.mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list" }),
        )
        .await,
    )
    .await;
    assert!(
        list_with_fb["result"]["tools"][0]["inputSchema"]
            .get("required")
            .is_none()
    );
    let default_call = read_json_rpc(
        app.call_tool("demo", &token, &session, "whoami", json!({}))
            .await,
    )
    .await;
    assert_eq!(tool_text(&default_call), "work");

    // DELETE ends the hub session and forwards DELETE to upstream sessions.
    let del = app
        .client()
        .delete(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("mcp-session-id", &session)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::NO_CONTENT);
    assert!(remote.seen().iter().any(|s| s.method == "DELETE"));
    let gone = app
        .mcp_post(
            "demo",
            Some(&token),
            Some(&session),
            &json!({ "jsonrpc": "2.0", "id": 11, "method": "ping" }),
        )
        .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn multi_profile_supports_2026_07_28_stateless_discover_and_headers(pool: PgPool) {
    let remote = FakeRemote::spawn(Behaviour {
        oauth: true,
        modern: true,
        ..Behaviour::default()
    })
    .await;
    let app = spawn(pool, &oauth_catalog(&remote)).await;
    let (alice, id) = app.user_with_instance("alice", "demo", "demo", &[]).await;
    let p1 = instance(&app, &alice, id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();
    rename_profile(&app, &alice, id, p1, "Work").await;
    let p2 = add_profile(&app, &alice, id, "Personal")
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    connect_profile(&app, &remote, &alice, id, p1, "work").await;
    connect_profile(&app, &remote, &alice, id, p2, "personal").await;
    app.post(
        &format!("/api/instances/{id}/start"),
        Some(&alice),
        json!({}),
    )
    .await;
    let token = connect(&app, &alice, "demo").await.access_token;

    // server/discover without session id returns only tools capability.
    let discover = app
        .client()
        .post(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-method", "server/discover")
        .body(json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover" }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(discover.status(), StatusCode::OK);
    assert!(discover.headers().get("mcp-session-id").is_none());
    let discover_body = read_json_rpc(discover).await;
    assert_eq!(
        discover_body["result"]["capabilities"],
        json!({ "tools": { "listChanged": true } })
    );

    // tools/call strips Mcp-Param-hub_profile while preserving Mcp-Method, Mcp-Name, and other params.
    let call = app
        .client()
        .post(format!("{}/mcp/demo", app.address))
        .bearer_auth(&token)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-method", "tools/call")
        .header("mcp-name", "echo")
        .header("mcp-param-hub_profile", "Personal")
        .header("mcp-param-msg", "hello")
        .body(tool_call("echo", json!({ "hub_profile": "Personal", "msg": "hello" })).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(call.status(), StatusCode::OK);
    let last = remote.last_seen();
    assert_eq!(
        last.headers.get("mcp-method").map(String::as_str),
        Some("tools/call")
    );
    assert_eq!(
        last.headers.get("mcp-name").map(String::as_str),
        Some("echo")
    );
    assert_eq!(
        last.headers.get("mcp-param-msg").map(String::as_str),
        Some("hello")
    );
    assert!(!last.headers.contains_key("mcp-param-hub_profile"));
}

#[sqlx::test]
async fn local_stdio_and_http_isolate_profile_processes_and_secrets(pool: PgPool) {
    let app = spawn(pool, LOCAL_CATALOG).await;

    // Stdio: two profiles get separate child processes and env values.
    let (alice, stdio_id) = app
        .user_with_instance(
            "alice",
            "s-demo",
            "stdio-demo",
            &[("TOKEN", "alpha-secret")],
        )
        .await;
    let p1 = instance(&app, &alice, stdio_id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();
    rename_profile(&app, &alice, stdio_id, p1, "Alpha").await;
    let p2 = add_profile(&app, &alice, stdio_id, "Beta")
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        app.send_json(
            Method::PUT,
            &format!("/api/instances/{stdio_id}/env/TOKEN?profile={p2}"),
            Some(&alice),
            json!({ "value": "beta-secret" }),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );

    let token = connect(&app, &alice, "s-demo").await.access_token;
    let (session, _) = app.initialize("s-demo", &token).await;

    let env_a: Value = serde_json::from_str(tool_text(
        &read_json_rpc(
            app.call_tool(
                "s-demo",
                &token,
                &session,
                "env",
                json!({ "hub_profile": "Alpha" }),
            )
            .await,
        )
        .await,
    ))
    .unwrap();
    let env_b: Value = serde_json::from_str(tool_text(
        &read_json_rpc(
            app.call_tool(
                "s-demo",
                &token,
                &session,
                "env",
                json!({ "hub_profile": "Beta" }),
            )
            .await,
        )
        .await,
    ))
    .unwrap();
    assert_eq!(env_a["TOKEN"], "alpha-secret");
    assert_eq!(env_b["TOKEN"], "beta-secret");

    let status: Value = app
        .get(&format!("/api/instances/{stdio_id}/status"), Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(status["live_processes"], 2);

    // HTTP mode: two profiles run two upstream processes and inject each profile's headers.
    let (_, http_id) = app
        .user_with_instance("alice", "h-demo", "http-demo", &[("TOKEN", "hdr-one")])
        .await;
    let hp1 = instance(&app, &alice, http_id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();
    rename_profile(&app, &alice, http_id, hp1, "One").await;
    let hp2 = add_profile(&app, &alice, http_id, "Two")
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    app.send_json(
        Method::PUT,
        &format!("/api/instances/{http_id}/env/TOKEN?profile={hp2}"),
        Some(&alice),
        json!({ "value": "hdr-two" }),
    )
    .await;

    let h_token = connect(&app, &alice, "h-demo").await.access_token;
    let (h_session, _) = app.initialize("h-demo", &h_token).await;
    let h1: Value = serde_json::from_str(tool_text(
        &read_json_rpc(
            app.call_tool(
                "h-demo",
                &h_token,
                &h_session,
                "headers",
                json!({ "hub_profile": "One" }),
            )
            .await,
        )
        .await,
    ))
    .unwrap();
    let h2: Value = serde_json::from_str(tool_text(
        &read_json_rpc(
            app.call_tool(
                "h-demo",
                &h_token,
                &h_session,
                "headers",
                json!({ "hub_profile": "Two" }),
            )
            .await,
        )
        .await,
    ))
    .unwrap();
    assert_eq!(h1["x-account"], "hdr-one");
    assert_eq!(h2["x-account"], "hdr-two");

    let h_status: Value = app
        .get(&format!("/api/instances/{http_id}/status"), Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(h_status["live_processes"], 2);
}

#[sqlx::test]
async fn legacy_v1_env_rows_remain_readable_and_upgrade_on_write(pool: PgPool) {
    let app = spawn(pool.clone(), LOCAL_CATALOG).await;
    let (alice, id) = app
        .user_with_instance("alice", "demo", "stdio-demo", &[("TOKEN", "v2-token")])
        .await;
    let profile_id = instance(&app, &alice, id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();

    // Unwrap Alice's DEK via her web session cookie and write a simulated pre-migration v1 row.
    let raw_cookie = alice.strip_prefix("mcphub_session=").unwrap();
    let session_token = crypto::Token::parse("", raw_cookie).unwrap();
    let session_row = sqlx::query!(
        "SELECT id, user_id, wrapped_dek FROM web_sessions WHERE token_hash = $1",
        session_token.hash(),
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let kek = session_token.kek(WrapKind::WebSession).unwrap();
    let dek = crypto::unwrap_dek(
        &kek,
        &session_row.wrapped_dek,
        WrapKind::WebSession,
        session_row.id,
        session_row.user_id,
    )
    .unwrap();

    let v1_host = crypto::encrypt_env_v1(&dek, id, "HOST", "legacy.example").unwrap();
    let v1_token = crypto::encrypt_env_v1(&dek, id, "TOKEN", "legacy-secret").unwrap();
    sqlx::query!(
        "INSERT INTO instance_env (profile_id, env_var, ciphertext, format_version)
         VALUES ($1, 'HOST', $2, 1)",
        profile_id,
        v1_host,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "UPDATE instance_env SET ciphertext = $2, format_version = 1
         WHERE profile_id = $1 AND env_var = 'TOKEN'",
        profile_id,
        v1_token,
    )
    .execute(&pool)
    .await
    .unwrap();

    // Non-secret v1 value reads back through the API.
    let described = instance(&app, &alice, id).await;
    let host_entry = described["profiles"][0]["env"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["var"] == "HOST")
        .unwrap();
    assert_eq!(host_entry["value"], "legacy.example");

    // Secret v1 value decrypts and reaches the spawned child process.
    let token = connect(&app, &alice, "demo").await.access_token;
    let (session, _) = app.initialize("demo", &token).await;
    let env: Value = serde_json::from_str(tool_text(
        &read_json_rpc(
            app.call_tool("demo", &token, &session, "env", json!({}))
                .await,
        )
        .await,
    ))
    .unwrap();
    assert_eq!(env["TOKEN"], "legacy-secret");
    assert_eq!(env["HOST"], "legacy.example");

    // Writing a new value upgrades the row to format_version = 2.
    assert_eq!(
        app.send_json(
            Method::PUT,
            &format!("/api/instances/{id}/env/TOKEN"),
            Some(&alice),
            json!({ "value": "upgraded-secret" }),
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    let version = sqlx::query_scalar!(
        "SELECT format_version FROM instance_env WHERE profile_id = $1 AND env_var = 'TOKEN'",
        profile_id,
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(version, 2);
}

#[sqlx::test]
async fn expired_connection_on_one_profile_does_not_break_the_other_and_shows_in_status(
    pool: PgPool,
) {
    let remote = FakeRemote::spawn(Behaviour {
        oauth: true,
        ..Behaviour::default()
    })
    .await;
    let app = spawn(pool, &oauth_catalog(&remote)).await;
    let (alice, id) = app.user_with_instance("alice", "demo", "demo", &[]).await;
    let p1 = instance(&app, &alice, id).await["profiles"][0]["id"]
        .as_i64()
        .unwrap();
    rename_profile(&app, &alice, id, p1, "Work").await;
    let p2 = add_profile(&app, &alice, id, "Personal")
        .await
        .json::<Value>()
        .await
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    connect_profile(&app, &remote, &alice, id, p1, "work").await;
    connect_profile(&app, &remote, &alice, id, p2, "personal").await;
    app.post(
        &format!("/api/instances/{id}/start"),
        Some(&alice),
        json!({}),
    )
    .await;
    let token = connect(&app, &alice, "demo").await.access_token;
    let (session, _) = app.initialize("demo", &token).await;

    // Revoke all access tokens and reject refresh; call Work so Work expires.
    remote.revoke_access_tokens();
    remote.change(|b| b.refresh = RefreshAnswer::Rejected);
    let failed = read_json_rpc(
        app.call_tool(
            "demo",
            &token,
            &session,
            "whoami",
            json!({ "hub_profile": "Work" }),
        )
        .await,
    )
    .await;
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("expired")
    );

    let described = instance(&app, &alice, id).await;
    assert_eq!(described["needs_attention"], "reconnect_required");
    assert_eq!(
        described["profiles"][0]["connection"]["state"],
        "reconnect_required"
    );
    assert_eq!(described["profiles"][1]["connection"]["state"], "connected");

    let status: Value = app
        .get(&format!("/api/instances/{id}/status"), Some(&alice))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(status["needs_attention"], "reconnect_required");

    // Re-enable refreshes: Personal still works even while Work needs reconnecting!
    remote.change(|b| b.refresh = RefreshAnswer::Works);
    let personal_ok = read_json_rpc(
        app.call_tool(
            "demo",
            &token,
            &session,
            "whoami",
            json!({ "hub_profile": "Personal" }),
        )
        .await,
    )
    .await;
    assert_eq!(tool_text(&personal_ok), "personal");
}
