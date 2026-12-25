//! The hub as an OAuth client of a remote server's login service.

use reqwest::{
    Method, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime};
use url::{Url, form_urlencoded};
use zeroize::Zeroizing;

use super::{
    ConnectError, basic_credentials,
    discovery::{LoginService, read_response},
};
use crate::outbound::Outbound;

/// Errors that say "not now" rather than "no".
const TEMPORARY_ERRORS: [&str; 3] = ["temporarily_unavailable", "slow_down", "server_error"];
/// Keeps a made-up lifetime from overflowing the date.
const MAX_LIFETIME_SECS: i64 = 10 * 365 * 24 * 60 * 60;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum AuthMethod {
    None,
    ClientSecretPost,
    ClientSecretBasic,
}

impl AuthMethod {
    const PREFERRED: [Self; 3] = [Self::None, Self::ClientSecretPost, Self::ClientSecretBasic];

    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClientSecretPost => "client_secret_post",
            Self::ClientSecretBasic => "client_secret_basic",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::PREFERRED
            .into_iter()
            .find(|method| method.as_str() == name)
    }
}

/// The client the hub registered for one connection.
#[derive(Deserialize, Serialize)]
pub struct ClientCredentials {
    pub id: String,
    secret: Option<Zeroizing<String>>,
    auth_method: AuthMethod,
}

/// Why a service refused a registration (RFC 7591).
#[derive(Default, Deserialize)]
struct Refusal {
    #[serde(default)]
    error: String,
    #[serde(default)]
    error_description: String,
}

#[derive(Deserialize)]
struct Registered {
    client_id: String,
    client_secret: Option<Zeroizing<String>>,
    token_endpoint_auth_method: Option<String>,
}

pub async fn register(
    outbound: &Outbound,
    trusted: Option<&Url>,
    service: &LoginService,
    redirect_uri: &str,
    is_loopback: bool,
) -> Result<ClientCredentials, ConnectError> {
    let endpoint = service
        .registration_endpoint
        .as_ref()
        .ok_or(ConnectError::NoRegistration)?;
    let wanted = match &service.auth_methods {
        Some(supported) => AuthMethod::PREFERRED
            .into_iter()
            .find(|method| supported.iter().any(|name| name == method.as_str()))
            .ok_or(ConnectError::NoLoginService)?,
        // What RFC 8414 says a missing list means.
        None => AuthMethod::ClientSecretBasic,
    };
    let mut body = json!({
        "client_name": "MCP Hub",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": wanted.as_str(),
        "application_type": if is_loopback { "native" } else { "web" },
    });
    if let Some(scope) = &service.scope {
        body["scope"] = json!(scope);
    }
    let request = outbound
        .request(Method::POST, endpoint, trusted)?
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .body(body.to_string());
    let (status, body) = read_response(request).await?;
    if !status.is_success() {
        let refusal: Refusal = body
            .and_then(|body| serde_json::from_slice(&body).ok())
            .unwrap_or_default();
        // The request holds no secrets, so the service can't echo any back.
        tracing::warn!(
            %status,
            error = %shortened(&refusal.error),
            description = %shortened(&refusal.error_description),
            "a login service refused to register the hub"
        );
        return Err(match refusal.error.as_str() {
            "invalid_redirect_uri" => ConnectError::AddressRefused,
            _ => ConnectError::Refused,
        });
    }
    let registered: Registered = body
        .and_then(|body| serde_json::from_slice(&body).ok())
        .ok_or(ConnectError::Refused)?;

    let auth_method = match &registered.token_endpoint_auth_method {
        Some(name) => AuthMethod::parse(name).ok_or(ConnectError::Refused)?,
        None => wanted,
    };
    if auth_method != AuthMethod::None && registered.client_secret.is_none() {
        return Err(ConnectError::Refused);
    }
    Ok(ClientCredentials {
        id: registered.client_id,
        secret: registered.client_secret,
        auth_method,
    })
}

/// Keeps a service's own text from flooding the log.
fn shortened(text: &str) -> String {
    text.chars().take(200).collect()
}

pub fn authorize_url(
    service: &LoginService,
    client: &ClientCredentials,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> Url {
    let mut url = service.authorization_endpoint.clone();
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &client.id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &service.resource);
        if let Some(scope) = &service.scope {
            query.append_pair("scope", scope);
        }
    }
    url
}

#[derive(Debug, PartialEq, Eq)]
pub enum TokenError {
    /// Worth trying again later.
    Temporary,
    /// The service said no: only a new login helps.
    Rejected,
}

#[derive(Debug, Deserialize)]
pub struct IssuedTokens {
    pub access_token: Zeroizing<String>,
    #[serde(default)]
    token_type: Option<String>,
    pub refresh_token: Option<Zeroizing<String>>,
    #[serde(default)]
    expires_in: Option<Value>,
}

impl IssuedTokens {
    pub fn expires_at(&self) -> Option<OffsetDateTime> {
        // Some services send the number as text.
        let seconds = match self.expires_in.as_ref()? {
            Value::String(text) => text.parse().ok()?,
            value => value.as_f64()? as i64,
        };
        let lifetime = Duration::seconds(seconds.clamp(0, MAX_LIFETIME_SECS));
        Some(OffsetDateTime::now_utc() + lifetime)
    }
}

#[allow(clippy::too_many_arguments)] // Each one is a parameter of the token request.
pub async fn exchange_code(
    outbound: &Outbound,
    trusted: Option<&Url>,
    endpoint: &Url,
    client: &ClientCredentials,
    resource: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<IssuedTokens, TokenError> {
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("resource", resource),
    ];
    request_tokens(outbound, trusted, endpoint, client, &fields).await
}

pub async fn refresh(
    outbound: &Outbound,
    trusted: Option<&Url>,
    endpoint: &Url,
    client: &ClientCredentials,
    resource: &str,
    refresh_token: &str,
) -> Result<IssuedTokens, TokenError> {
    let fields = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("resource", resource),
    ];
    request_tokens(outbound, trusted, endpoint, client, &fields).await
}

async fn request_tokens(
    outbound: &Outbound,
    trusted: Option<&Url>,
    endpoint: &Url,
    client: &ClientCredentials,
    fields: &[(&str, &str)],
) -> Result<IssuedTokens, TokenError> {
    let mut request = outbound
        .request(Method::POST, endpoint, trusted)
        .map_err(|_| TokenError::Temporary)?
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(ACCEPT, "application/json");
    if let (AuthMethod::ClientSecretBasic, Some(secret)) = (client.auth_method, &client.secret) {
        let credentials = basic_credentials(&client.id, secret);
        request = request.header(AUTHORIZATION, credentials.as_str());
    }
    let body = token_form(client, fields);

    let (status, body) = read_response(request.body(body))
        .await
        .map_err(|_| TokenError::Temporary)?;
    read_tokens(status, body.as_deref().unwrap_or_default())
}

fn token_form(client: &ClientCredentials, fields: &[(&str, &str)]) -> String {
    let mut form = form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(fields);
    if client.auth_method != AuthMethod::ClientSecretBasic {
        form.append_pair("client_id", &client.id);
    }
    if let (AuthMethod::ClientSecretPost, Some(secret)) = (client.auth_method, &client.secret) {
        form.append_pair("client_secret", secret);
    }
    form.finish()
}

fn read_tokens(status: StatusCode, body: &[u8]) -> Result<IssuedTokens, TokenError> {
    if status.is_success() {
        let issued: IssuedTokens =
            serde_json::from_slice(body).map_err(|_| TokenError::Temporary)?;
        let is_bearer = issued
            .token_type
            .as_deref()
            .is_none_or(|kind| kind.eq_ignore_ascii_case("bearer"));
        return if is_bearer {
            Ok(issued)
        } else {
            Err(TokenError::Rejected)
        };
    }

    let error = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|body| body["error"].as_str().map(str::to_owned));
    // Only a clear answer ends a connection: a proxy's error page must not.
    let is_final = status.is_client_error()
        && status != StatusCode::TOO_MANY_REQUESTS
        && status != StatusCode::REQUEST_TIMEOUT
        && error.is_some_and(|error| !TEMPORARY_ERRORS.contains(&error.as_str()));
    tracing::warn!(%status, is_final, "a login service refused to issue tokens");
    Err(if is_final {
        TokenError::Rejected
    } else {
        TokenError::Temporary
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(status: u16, body: &str) -> Result<IssuedTokens, TokenError> {
        read_tokens(StatusCode::from_u16(status).unwrap(), body.as_bytes())
    }

    #[test]
    fn only_a_clear_no_counts_as_rejected() {
        for (status, body) in [
            (400, r#"{ "error": "invalid_grant" }"#),
            (401, r#"{ "error": "invalid_client" }"#),
        ] {
            assert_eq!(outcome(status, body).unwrap_err(), TokenError::Rejected);
        }
        for (status, body) in [
            (400, "<html>bad gateway</html>"),
            (400, r#"{ "error": "temporarily_unavailable" }"#),
            (403, ""),
            (429, r#"{ "error": "invalid_grant" }"#),
            (500, r#"{ "error": "invalid_grant" }"#),
            (503, ""),
            (200, "not json"),
        ] {
            assert_eq!(
                outcome(status, body).unwrap_err(),
                TokenError::Temporary,
                "{status} {body}"
            );
        }
    }

    #[test]
    fn lifetimes_are_read_as_numbers_or_text() {
        let lifetime = |expires_in: &str| {
            let body = format!(r#"{{ "access_token": "a", "expires_in": {expires_in} }}"#);
            let expires_at = outcome(200, &body).unwrap().expires_at()?;
            Some((expires_at - OffsetDateTime::now_utc()).whole_minutes())
        };
        assert_eq!(lifetime("3630"), Some(60));
        assert_eq!(lifetime("3630.5"), Some(60));
        assert_eq!(lifetime(r#""3630""#), Some(60));
        assert_eq!(lifetime("null"), None);
        assert_eq!(lifetime(r#""soon""#), None);
        assert!(lifetime("1e300").is_some());
    }

    #[test]
    fn only_bearer_tokens_are_accepted() {
        let body = |kind: &str| format!(r#"{{ "access_token": "a", "token_type": "{kind}" }}"#);
        assert!(outcome(200, &body("bearer")).is_ok());
        assert!(outcome(200, &body("Bearer")).is_ok());
        assert_eq!(
            outcome(200, &body("mac")).unwrap_err(),
            TokenError::Rejected
        );
    }
}
