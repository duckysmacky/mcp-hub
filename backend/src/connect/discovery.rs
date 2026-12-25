//! Finds a remote server's login service by the MCP authorization spec: the server's 401
//! names its resource metadata (RFC 9728), and that names the service (RFC 8414).

use std::time::Duration;

use reqwest::{
    Method, RequestBuilder, StatusCode,
    header::{ACCEPT, CONTENT_TYPE, HeaderMap, WWW_AUTHENTICATE},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use url::Url;

use super::ConnectError;
use crate::{catalog::RemoteServer, outbound::Outbound};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// What a login service told about itself, already checked.
#[derive(Debug)]
pub struct LoginService {
    pub issuer: String,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    pub registration_endpoint: Option<Url>,
    pub auth_methods: Option<Vec<String>>,
    /// Whether it promises an `iss` parameter in the callback.
    pub names_itself: bool,
    /// Space separated. `None` asks for whatever the service gives by default.
    pub scope: Option<String>,
    /// The server's own name for itself, sent as `resource`.
    pub resource: String,
}

#[derive(Debug)]
pub struct Probe {
    pub status: StatusCode,
    resource_metadata: Option<String>,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct ResourceMetadata {
    resource: String,
    #[serde(default)]
    authorization_servers: Vec<String>,
    scopes_supported: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct ServiceMetadata {
    issuer: String,
    authorization_endpoint: Url,
    token_endpoint: Url,
    registration_endpoint: Option<Url>,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    scopes_supported: Option<Vec<String>>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
}

/// Sends an `initialize` without credentials, to see what the server says about that.
pub async fn probe(outbound: &Outbound, server: &RemoteServer) -> Result<Probe, ConnectError> {
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "mcp-hub", "version": env!("CARGO_PKG_VERSION") },
        },
    });
    let request = outbound
        .request(Method::POST, &server.url, server.trusted_url())?
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .body(message.to_string());
    let response = tokio::time::timeout(TIMEOUT, request.send())
        .await
        .map_err(|_| ConnectError::Unreachable)?
        .map_err(|_| ConnectError::Unreachable)?;
    Ok(Probe {
        status: response.status(),
        resource_metadata: challenge_param(response.headers(), "resource_metadata"),
        scope: challenge_param(response.headers(), "scope"),
    })
}

/// Reads a parameter of a `WWW-Authenticate` challenge.
fn challenge_param(headers: &HeaderMap, wanted: &str) -> Option<String> {
    headers
        .get_all(WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|challenge| {
            let mut rest = challenge;
            while let Some(equals) = rest.find('=') {
                let name = rest[..equals].rsplit([' ', ',']).next().unwrap_or_default();
                let after = &rest[equals + 1..];
                let (value, remainder) = match after.strip_prefix('"') {
                    Some(quoted) => quoted.split_once('"')?,
                    None => after.split_at(after.find([',', ' ']).unwrap_or(after.len())),
                };
                if name.eq_ignore_ascii_case(wanted) {
                    return Some(value.to_owned());
                }
                rest = remainder;
            }
            None
        })
}

/// Reads a whole response within the limits. `None` if it's too large or never ends.
pub(super) async fn read_response(
    request: RequestBuilder,
) -> Result<(StatusCode, Option<Vec<u8>>), ConnectError> {
    let read = async {
        let mut response = request.send().await?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_RESPONSE_BYTES {
                return Ok((response.status(), None));
            }
        }
        Ok((response.status(), Some(body)))
    };
    tokio::time::timeout(TIMEOUT, read)
        .await
        .map_err(|_| ConnectError::Unreachable)?
        .map_err(|_: reqwest::Error| ConnectError::Unreachable)
}

/// Fetches a metadata document. `None` if there is none at this address.
async fn fetch<T: DeserializeOwned>(
    outbound: &Outbound,
    server: &RemoteServer,
    url: &Url,
) -> Result<Option<T>, ConnectError> {
    let request = outbound
        .request(Method::GET, url, server.trusted_url())?
        .header(ACCEPT, "application/json");
    let (status, body) = read_response(request).await?;
    if !status.is_success() {
        return Ok(None);
    }
    Ok(body.and_then(|body| serde_json::from_slice(&body).ok()))
}

pub async fn discover(
    outbound: &Outbound,
    server: &RemoteServer,
    probe: &Probe,
) -> Result<LoginService, ConnectError> {
    let resource = find_resource(outbound, server, probe).await?;
    let (issuer, resource, resource_scopes) = match resource {
        Some(metadata) => {
            let issuer = metadata
                .authorization_servers
                .into_iter()
                .next()
                .ok_or(ConnectError::NoLoginService)?;
            (issuer, metadata.resource, metadata.scopes_supported)
        }
        // Servers from before resource metadata existed are their own login service.
        None => {
            let mut resource = server.url.clone();
            resource.set_query(None);
            let issuer = server.url.origin().ascii_serialization();
            (issuer, resource.into(), None)
        }
    };

    let service = find_service(outbound, server, &issuer).await?;
    if !service
        .code_challenge_methods_supported
        .iter()
        .any(|method| method == "S256")
    {
        return Err(ConnectError::NoPkce);
    }
    // The user's browser is sent there, so it must not be `javascript:` or an unsafe http.
    let endpoint = &service.authorization_endpoint;
    let is_trusted = server
        .trusted_url()
        .is_some_and(|trusted| trusted.origin() == endpoint.origin());
    let may_use_http = is_trusted || outbound.allows_http();
    if endpoint.scheme() != "https" && !(endpoint.scheme() == "http" && may_use_http) {
        return Err(ConnectError::NoLoginService);
    }

    let asked_scope = probe.scope.clone();
    let scope = asked_scope
        .or_else(|| resource_scopes.map(|scopes| scopes.join(" ")))
        .filter(|scope| !scope.is_empty());
    Ok(LoginService {
        scope: scope.map(|scope| with_offline_access(scope, service.scopes_supported.as_deref())),
        issuer: service.issuer,
        authorization_endpoint: service.authorization_endpoint,
        token_endpoint: service.token_endpoint,
        registration_endpoint: service.registration_endpoint,
        auth_methods: service.token_endpoint_auth_methods_supported,
        names_itself: service.authorization_response_iss_parameter_supported,
        resource,
    })
}

/// Services that list this scope only give a refresh token when it's asked for.
fn with_offline_access(scope: String, supported: Option<&[String]>) -> String {
    const OFFLINE_ACCESS: &str = "offline_access";
    let is_supported = supported
        .unwrap_or_default()
        .iter()
        .any(|name| name == OFFLINE_ACCESS);
    if is_supported && !scope.split(' ').any(|name| name == OFFLINE_ACCESS) {
        format!("{scope} {OFFLINE_ACCESS}")
    } else {
        scope
    }
}

async fn find_resource(
    outbound: &Outbound,
    server: &RemoteServer,
    probe: &Probe,
) -> Result<Option<ResourceMetadata>, ConnectError> {
    let candidates = match &probe.resource_metadata {
        Some(address) => vec![
            server
                .url
                .join(address)
                .map_err(|_| ConnectError::NoLoginService)?,
        ],
        None => well_known(&server.url, "oauth-protected-resource"),
    };
    let was_named = probe.resource_metadata.is_some();
    for url in candidates {
        if let Some(metadata) = fetch::<ResourceMetadata>(outbound, server, &url).await? {
            if !covers(&metadata.resource, &server.url) {
                return Err(ConnectError::NoLoginService);
            }
            return Ok(Some(metadata));
        }
    }
    if was_named {
        return Err(ConnectError::NoLoginService);
    }
    Ok(None)
}

/// The well-known addresses for a URL with a path: with the path appended, then without.
fn well_known(url: &Url, document: &str) -> Vec<Url> {
    let path = url.path().trim_end_matches('/');
    let mut addresses = Vec::new();
    for suffix in [path, ""] {
        let mut address = url.clone();
        address.set_query(None);
        address.set_path(&format!("/.well-known/{document}{suffix}"));
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    addresses
}

/// Whether a resource identifier can speak for a server: the same origin, and the server's
/// path or a parent of it. Otherwise a token meant for one server would be sent to another.
fn covers(resource: &str, server_url: &Url) -> bool {
    let Ok(resource) = Url::parse(resource) else {
        return false;
    };
    let resource_path = resource.path().trim_end_matches('/');
    let is_parent = server_url
        .path()
        .strip_prefix(resource_path)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    resource.origin() == server_url.origin() && is_parent
}

async fn find_service(
    outbound: &Outbound,
    server: &RemoteServer,
    issuer: &str,
) -> Result<ServiceMetadata, ConnectError> {
    let issuer_url = Url::parse(issuer).map_err(|_| ConnectError::NoLoginService)?;
    let path = issuer_url.path().trim_end_matches('/');
    let mut paths = vec![
        format!("/.well-known/oauth-authorization-server{path}"),
        format!("/.well-known/openid-configuration{path}"),
    ];
    if !path.is_empty() {
        paths.push(format!("{path}/.well-known/openid-configuration"));
    }
    for path in paths {
        let mut url = issuer_url.clone();
        url.set_query(None);
        url.set_path(&path);
        let metadata = fetch::<ServiceMetadata>(outbound, server, &url).await?;
        // A document about another issuer could send users to a different service.
        if let Some(metadata) = metadata
            && metadata.issuer.trim_end_matches('/') == issuer.trim_end_matches('/')
        {
            return Ok(metadata);
        }
    }
    Err(ConnectError::NoLoginService)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(challenge: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(WWW_AUTHENTICATE, challenge.parse().unwrap());
        headers
    }

    #[test]
    fn challenge_parameters_are_read() {
        let metadata = "https://example.com/.well-known/oauth-protected-resource?a=b";
        for challenge in [
            format!("Bearer resource_metadata=\"{metadata}\", scope=\"read write\""),
            format!(
                "Bearer error=\"invalid_token\",scope=\"read write\",resource_metadata=\"{metadata}\""
            ),
            format!("Bearer realm=x, Scope=\"read write\", Resource_Metadata={metadata}"),
        ] {
            let headers = headers(&challenge);
            assert_eq!(
                challenge_param(&headers, "resource_metadata").as_deref(),
                Some(metadata),
                "{challenge}"
            );
            assert_eq!(
                challenge_param(&headers, "scope").as_deref(),
                Some("read write"),
                "{challenge}"
            );
        }
        for challenge in [
            "Bearer",
            "Bearer scope=\"unterminated",
            "Basic realm=\"scope\"",
        ] {
            assert_eq!(challenge_param(&headers(challenge), "scope"), None);
        }
    }

    #[test]
    fn a_resource_must_cover_the_server() {
        let server: Url = "https://example.com/http/mcp".parse().unwrap();
        for resource in [
            "https://example.com/http/mcp",
            "https://example.com/http/mcp/",
            "https://example.com/http",
            "https://example.com",
        ] {
            assert!(covers(resource, &server), "{resource}");
        }
        for resource in [
            "https://example.com/htt",
            "https://example.com/other",
            "https://example.com/http/mcp/more",
            "https://other.example.com/http/mcp",
            "http://example.com/http/mcp",
            "https://example.com:8443/http/mcp",
            "example",
        ] {
            assert!(!covers(resource, &server), "{resource}");
        }
    }

    #[test]
    fn well_known_addresses_try_the_path_first() {
        let addresses = |url: &str| -> Vec<String> {
            well_known(&url.parse().unwrap(), "x")
                .into_iter()
                .map(Into::into)
                .collect()
        };
        assert_eq!(
            addresses("https://example.com/a/mcp?q=1"),
            [
                "https://example.com/.well-known/x/a/mcp",
                "https://example.com/.well-known/x"
            ]
        );
        assert_eq!(
            addresses("https://example.com"),
            ["https://example.com/.well-known/x"]
        );
    }

    #[test]
    fn offline_access_is_only_added_where_it_is_known() {
        let supported = ["read".to_owned(), "offline_access".to_owned()];
        let add = |scope: &str, supported| with_offline_access(scope.to_owned(), supported);
        assert_eq!(add("read", Some(&supported)), "read offline_access");
        assert_eq!(
            add("offline_access read", Some(&supported)),
            "offline_access read"
        );
        assert_eq!(add("read", None), "read");
    }
}
