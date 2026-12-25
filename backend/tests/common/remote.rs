//! A remote MCP server and its OAuth login service, in this process and on loopback.

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Form, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use futures::{StreamExt, stream};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RefreshAnswer {
    #[default]
    Works,
    Rejected,
    Down,
}

/// How the server behaves. Tests change it while it runs.
#[derive(Clone, Debug)]
pub struct Behaviour {
    /// Requests need one of the login service's tokens.
    pub oauth: bool,
    /// Requests need this `Authorization` value.
    pub required_authorization: Option<String>,
    /// The 2026-07-28 spec: no sessions, and headers that must match the body.
    pub modern: bool,
    pub tool_list_as_events: bool,
    pub forced_status: Option<u16>,
    /// Extra tools exposed only to specific accounts (account -> tool objects).
    pub extra_tools: HashMap<String, Vec<Value>>,
    /// If true, `tools/list` splits across two pages with `nextCursor` and sets `cacheScope`.
    pub paginated_tools: bool,
    /// When set, non-initialize calls for this account return 404.
    pub expire_account: Option<String>,

    pub registration: bool,
    /// Registration fails because the redirect address isn't on the service's list.
    pub refuses_redirect: bool,
    pub pkce: bool,
    pub issuer: Option<String>,
    pub resource: Option<String>,
    pub names_itself: bool,
    pub auth_methods: Value,
    pub token_lifetime_secs: i64,
    pub gives_refresh_token: bool,
    pub refresh: RefreshAnswer,
    pub refresh_delay: Duration,
}

impl Default for Behaviour {
    fn default() -> Self {
        Self {
            oauth: false,
            required_authorization: None,
            modern: false,
            tool_list_as_events: false,
            forced_status: None,
            extra_tools: HashMap::new(),
            paginated_tools: false,
            expire_account: None,
            registration: true,
            refuses_redirect: false,
            pkce: true,
            issuer: None,
            resource: None,
            names_itself: true,
            auth_methods: json!(["none"]),
            token_lifetime_secs: 3600,
            gives_refresh_token: true,
            refresh: RefreshAnswer::Works,
            refresh_delay: Duration::ZERO,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

#[derive(Default)]
struct Login {
    codes: HashMap<String, HashMap<String, String>>,
    /// Access token to the account it belongs to.
    access_tokens: HashMap<String, String>,
    refresh_tokens: HashMap<String, String>,
    token_requests: Vec<(HashMap<String, String>, Option<String>)>,
}

#[derive(Clone)]
pub struct FakeRemote {
    pub origin: String,
    behaviour: Arc<Mutex<Behaviour>>,
    seen: Arc<Mutex<Vec<Seen>>>,
    login: Arc<Mutex<Login>>,
    counter: Arc<AtomicUsize>,
    open_streams: Arc<AtomicUsize>,
}

struct StreamGuard(Arc<AtomicUsize>);

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl FakeRemote {
    pub async fn spawn(behaviour: Behaviour) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let remote = Self {
            origin: format!("http://{}", listener.local_addr().unwrap()),
            behaviour: Arc::new(Mutex::new(behaviour)),
            seen: Arc::default(),
            login: Arc::default(),
            counter: Arc::default(),
            open_streams: Arc::default(),
        };
        let router = Router::new()
            .route("/mcp", post(mcp_post).get(mcp_get).delete(mcp_delete))
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(resource_metadata),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(service_metadata),
            )
            .route("/register", post(register))
            .route("/token", post(token))
            .with_state(remote.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        remote
    }

    pub fn url(&self) -> String {
        format!("{}/mcp", self.origin)
    }

    pub fn change(&self, change: impl FnOnce(&mut Behaviour)) {
        change(&mut self.behaviour.lock().unwrap());
    }

    fn behaviour(&self) -> Behaviour {
        self.behaviour.lock().unwrap().clone()
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub fn last_seen(&self) -> Seen {
        self.seen().pop().unwrap()
    }

    pub fn open_streams(&self) -> usize {
        self.open_streams.load(Ordering::SeqCst)
    }

    /// Forms sent to the token endpoint, with the `Authorization` header of each.
    pub fn token_requests(&self) -> Vec<(HashMap<String, String>, Option<String>)> {
        self.login.lock().unwrap().token_requests.clone()
    }

    pub fn refresh_count(&self) -> usize {
        self.token_requests()
            .iter()
            .filter(|(form, _)| form["grant_type"] == "refresh_token")
            .count()
    }

    pub fn revoke_access_tokens(&self) {
        self.login.lock().unwrap().access_tokens.clear();
    }

    fn next(&self, prefix: &str) -> String {
        let number = self.counter.fetch_add(1, Ordering::SeqCst);
        format!("{prefix}-{number}")
    }

    /// Logs in as `account` and approves, returning the query for the hub's callback.
    pub fn approve(&self, authorize_url: &str, account: &str) -> String {
        let url = url::Url::parse(authorize_url).unwrap();
        let mut request: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(request["response_type"], "code");
        assert_eq!(request["code_challenge_method"], "S256");
        let state = request["state"].clone();
        request.insert("account".to_owned(), account.to_owned());
        let code = self.next("code");
        self.login
            .lock()
            .unwrap()
            .codes
            .insert(code.clone(), request);
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("code", &code)
            .append_pair("state", &state);
        if self.behaviour().names_itself {
            query.append_pair("iss", &self.origin);
        }
        query.finish()
    }

    fn issue(&self, account: &str) -> Value {
        let behaviour = self.behaviour();
        let access_token = self.next("service-access");
        let mut login = self.login.lock().unwrap();
        login
            .access_tokens
            .insert(access_token.clone(), account.to_owned());
        let mut issued = json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": behaviour.token_lifetime_secs,
        });
        if behaviour.gives_refresh_token {
            let refresh_token = self.next("service-refresh");
            login
                .refresh_tokens
                .insert(refresh_token.clone(), account.to_owned());
            issued["refresh_token"] = json!(refresh_token);
        }
        issued
    }

    /// The account a request acts as, or the response that refuses it.
    fn authenticate(&self, headers: &HeaderMap) -> Result<String, Box<Response>> {
        let behaviour = self.behaviour();
        let sent = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        if let Some(required) = &behaviour.required_authorization
            && sent != Some(required)
        {
            return Err(Box::new(StatusCode::UNAUTHORIZED.into_response()));
        }
        if !behaviour.oauth {
            return Ok("nobody".to_owned());
        }
        let account = sent
            .and_then(|value| value.strip_prefix("Bearer "))
            .and_then(|token| self.login.lock().unwrap().access_tokens.get(token).cloned());
        account.ok_or_else(|| {
            let challenge = format!(
                "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\", \
                 scope=\"read write\"",
                self.origin
            );
            Box::new(
                (
                    StatusCode::UNAUTHORIZED,
                    [(header::WWW_AUTHENTICATE, challenge)],
                )
                    .into_response(),
            )
        })
    }
}

fn header_map(headers: &HeaderMap) -> HashMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            (
                name.to_string(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

fn tools() -> Value {
    json!([
        { "name": "echo", "description": "Echoes", "inputSchema": { "type": "object" } },
        { "name": "danger", "description": "Dangerous", "inputSchema": { "type": "object" } },
        { "name": "whoami", "inputSchema": { "type": "object", "properties": {} } },
    ])
}

async fn mcp_post(State(remote): State<FakeRemote>, headers: HeaderMap, body: Bytes) -> Response {
    let message: Value = serde_json::from_slice(&body).unwrap();
    remote.seen.lock().unwrap().push(Seen {
        method: "POST".to_owned(),
        headers: header_map(&headers),
        body: message.clone(),
    });
    let behaviour = remote.behaviour();
    if let Some(status) = behaviour.forced_status {
        return (
            StatusCode::from_u16(status).unwrap(),
            [(header::LOCATION, "http://127.0.0.1:1/elsewhere")],
        )
            .into_response();
    }
    let account = match remote.authenticate(&headers) {
        Ok(account) => account,
        Err(refused) => return *refused,
    };

    let method = message["method"].as_str().unwrap_or_default();
    let id = message["id"].clone();
    let session = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok());
    if behaviour.modern {
        let named = headers
            .get("mcp-method")
            .and_then(|value| value.to_str().ok());
        if named != Some(method) {
            let error = json!({ "code": -32020, "message": "header mismatch" });
            let body = json!({ "jsonrpc": "2.0", "id": id, "error": error });
            return (StatusCode::BAD_REQUEST, Json(body)).into_response();
        }
    } else if method != "initialize" {
        if behaviour.expire_account.as_deref() == Some(account.as_str()) {
            return StatusCode::NOT_FOUND.into_response();
        }
        match session {
            None => return StatusCode::BAD_REQUEST.into_response(),
            Some(session) if !session.starts_with("remote-session") => {
                return StatusCode::NOT_FOUND.into_response();
            }
            Some(_) => {}
        }
    }
    if id.is_null() {
        return StatusCode::ACCEPTED.into_response();
    }

    let result = match method {
        "initialize" | "server/discover" => json!({
            "protocolVersion": if behaviour.modern { "2026-07-28" } else { "2025-11-25" },
            "capabilities": {
                "tools": { "listChanged": true },
                "resources": {},
                "prompts": {},
            },
            "serverInfo": { "name": "fake-remote", "version": "1" },
            "clientCapabilities": message["params"]["capabilities"],
        }),
        "tools/list" => {
            let mut list = tools().as_array().unwrap().clone();
            if let Some(extra) = behaviour.extra_tools.get(&account) {
                list.extend(extra.iter().cloned());
            }
            if behaviour.paginated_tools {
                let cursor = message["params"]["cursor"].as_str();
                match cursor {
                    None => json!({
                        "tools": &list[..1],
                        "nextCursor": "page-2",
                        "cacheScope": "public",
                    }),
                    Some("page-2") => json!({
                        "tools": &list[1..],
                        "cacheScope": "public",
                    }),
                    _ => json!({ "tools": [] }),
                }
            } else {
                json!({ "tools": list })
            }
        }
        "tools/call" => {
            let text = match message["params"]["name"].as_str().unwrap() {
                "whoami" => account,
                _ => message["params"]["arguments"].to_string(),
            };
            json!({ "content": [{ "type": "text", "text": text }] })
        }
        _ => json!({}),
    };
    let answer = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    let mut response = if method == "tools/list" && behaviour.tool_list_as_events {
        let events = format!("id: 1\ndata: \n\ndata: {answer}\n\n");
        ([(header::CONTENT_TYPE, "text/event-stream")], events).into_response()
    } else {
        Json(answer).into_response()
    };
    if method == "initialize" && !behaviour.modern {
        let session = remote.next("remote-session");
        response
            .headers_mut()
            .insert("mcp-session-id", session.parse().unwrap());
    }
    response
        .headers_mut()
        .insert("set-cookie", "remote=1".parse().unwrap());
    response
}

/// Replays a tool list, then stays open.
async fn mcp_get(State(remote): State<FakeRemote>, headers: HeaderMap) -> Response {
    if remote.behaviour().modern {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if let Err(refused) = remote.authenticate(&headers) {
        return *refused;
    }
    let list = json!({ "jsonrpc": "2.0", "id": 9, "result": { "tools": tools() } });
    let first = format!("id: 7\ndata: \n\ndata: {list}\n\n");
    remote.open_streams.fetch_add(1, Ordering::SeqCst);
    let guard = StreamGuard(remote.open_streams.clone());
    let events = stream::once(async move { Ok::<_, Infallible>(first) })
        .chain(stream::pending())
        .map(move |event| {
            let _guard = &guard;
            event
        });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(events),
    )
        .into_response()
}

async fn mcp_delete(State(remote): State<FakeRemote>, headers: HeaderMap) -> StatusCode {
    remote.seen.lock().unwrap().push(Seen {
        method: "DELETE".to_owned(),
        headers: header_map(&headers),
        body: Value::Null,
    });
    StatusCode::NO_CONTENT
}

async fn resource_metadata(State(remote): State<FakeRemote>) -> Response {
    let behaviour = remote.behaviour();
    if !behaviour.oauth {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(json!({
        "resource": behaviour.resource.unwrap_or_else(|| remote.url()),
        "authorization_servers": [remote.origin],
    }))
    .into_response()
}

async fn service_metadata(State(remote): State<FakeRemote>) -> Response {
    let behaviour = remote.behaviour();
    if !behaviour.oauth {
        return StatusCode::NOT_FOUND.into_response();
    }
    let origin = &remote.origin;
    let mut metadata = json!({
        "issuer": behaviour.issuer.unwrap_or_else(|| origin.clone()),
        "authorization_endpoint": format!("{origin}/authorize?theme=dark"),
        "token_endpoint": format!("{origin}/token"),
        "code_challenge_methods_supported": if behaviour.pkce { ["S256"] } else { ["plain"] },
        "token_endpoint_auth_methods_supported": behaviour.auth_methods,
        "scopes_supported": ["read", "write", "offline_access"],
        "authorization_response_iss_parameter_supported": behaviour.names_itself,
    });
    if behaviour.registration {
        metadata["registration_endpoint"] = json!(format!("{origin}/register"));
    }
    Json(metadata).into_response()
}

async fn register(State(remote): State<FakeRemote>, body: Bytes) -> Response {
    let request: Value = serde_json::from_slice(&body).unwrap();
    if remote.behaviour().refuses_redirect {
        let body = json!({ "error": "invalid_redirect_uri", "error_description": "service text" });
        return (StatusCode::BAD_REQUEST, Json(body)).into_response();
    }
    let mut client = request.clone();
    client["client_id"] = json!(remote.next("client"));
    if request["token_endpoint_auth_method"] != "none" {
        client["client_secret"] = json!("client secret/1");
    }
    (StatusCode::CREATED, Json(client)).into_response()
}

async fn token(
    State(remote): State<FakeRemote>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .map(|value| value.to_str().unwrap().to_owned());
    remote
        .login
        .lock()
        .unwrap()
        .token_requests
        .push((form.clone(), authorization));
    let invalid_grant = || {
        let body = json!({ "error": "invalid_grant", "error_description": "service text" });
        (StatusCode::BAD_REQUEST, Json(body)).into_response()
    };

    if form["grant_type"] == "authorization_code" {
        let request = remote.login.lock().unwrap().codes.remove(&form["code"]);
        let Some(request) = request else {
            return invalid_grant();
        };
        let is_right =
            mcp_hub::crypto::pkce_matches(&form["code_verifier"], &request["code_challenge"])
                && form["redirect_uri"] == request["redirect_uri"]
                && form["resource"] == request["resource"];
        return if is_right {
            Json(remote.issue(&request["account"])).into_response()
        } else {
            invalid_grant()
        };
    }

    let behaviour = remote.behaviour();
    tokio::time::sleep(behaviour.refresh_delay).await;
    match behaviour.refresh {
        RefreshAnswer::Down => {
            return (StatusCode::BAD_GATEWAY, "<html>down</html>").into_response();
        }
        RefreshAnswer::Rejected => return invalid_grant(),
        RefreshAnswer::Works => {}
    }
    // Each one works once, like at services that rotate them.
    let account = remote
        .login
        .lock()
        .unwrap()
        .refresh_tokens
        .remove(&form["refresh_token"]);
    match account {
        Some(account) => Json(remote.issue(&account)).into_response(),
        None => invalid_grant(),
    }
}
