//! Servers the hub doesn't run: only a URL and how to authenticate there.

use std::collections::BTreeMap;

use axum::http::HeaderName;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::PublicUrl;

use super::{
    EnvSpec, MAX_CUSTOM_TEXT_BYTES, ServerTemplate, header_vars, headers_too_long, validate_headers,
};

/// Set by the hub for every relayed message, on top of [`super::FORBIDDEN_HEADERS`].
const HUB_HEADERS: [&str; 7] = [
    "accept",
    "connection",
    "content-type",
    "cookie",
    "te",
    "transfer-encoding",
    "upgrade",
];

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAuth {
    /// Nothing, or a token the entry's `headers` carry.
    #[default]
    None,
    Oauth,
}

#[derive(Clone, Debug)]
pub struct RemoteServer {
    pub url: Url,
    pub auth: RemoteAuth,
    /// Header name to template, where `{VAR}` is replaced by that user's value.
    pub headers: BTreeMap<String, String>,
    /// Written by the operator, who may point at their own network. A user may not.
    pub from_catalog: bool,
}

/// The remote kind of [`super::CustomServer`].
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CustomRemote {
    pub url: String,
    #[serde(default)]
    pub auth: RemoteAuth,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub env: Vec<EnvSpec>,
}

impl CustomRemote {
    pub(super) fn to_server(&self) -> Result<RemoteServer, String> {
        Ok(RemoteServer {
            url: parse_url(&self.url)?,
            auth: self.auth,
            headers: self.headers.clone(),
            from_catalog: false,
        })
    }

    pub(super) fn check_bounds(&self) -> Result<(), String> {
        if self.url.len() > MAX_CUSTOM_TEXT_BYTES {
            return Err("the URL is too long".to_owned());
        }
        if headers_too_long(&self.headers) {
            return Err("the headers are too long".to_owned());
        }
        Ok(())
    }
}

/// The messages never repeat the URL, which could hold a password.
pub(super) fn parse_url(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|_| "the URL is not valid")?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err("the URL must start with https://".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the URL must not contain a username or password".to_owned());
    }
    if url.fragment().is_some() {
        return Err("the URL must not contain a fragment".to_owned());
    }
    Ok(url)
}

impl RemoteServer {
    /// The address whose origin the hub may connect to without checking where it leads.
    pub fn trusted_url(&self) -> Option<&Url> {
        self.from_catalog.then_some(&self.url)
    }

    /// Whether this is the hub itself. An instance could then call itself forever.
    pub fn is_hub(&self, public_url: &PublicUrl) -> bool {
        self.url.origin().ascii_serialization() == public_url.as_str()
    }

    pub(super) fn validate(&self, server: &ServerTemplate) -> Result<(), String> {
        // Stored unencrypted and shown back, while a query string often holds a key.
        if !self.from_catalog && self.url.query().is_some() {
            return Err("the URL must not contain a query string".to_owned());
        }

        validate_headers(server, &self.headers)?;
        for name in self.headers.keys() {
            let header = HeaderName::try_from(name.as_str())
                .map_err(|_| format!("invalid header name {name}"))?;
            if HUB_HEADERS.contains(&header.as_str()) || header.as_str().starts_with("mcp-") {
                return Err(format!("header {name} is managed by the hub"));
            }
            if self.auth == RemoteAuth::Oauth && header == "authorization" {
                return Err(format!("header {name} can't be used with auth = \"oauth\""));
            }
        }

        let used = header_vars(&self.headers);
        match server
            .env
            .iter()
            .find(|spec| !used.contains(spec.name.as_str()))
        {
            Some(unused) => Err(format!(
                "no header uses env var {}, and a remote server has no process to give it to",
                unused.name
            )),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Catalog, CustomServer, ServerType};
    use super::*;

    fn entry(fields: &str) -> Result<Catalog, super::super::CatalogError> {
        Catalog::parse(&format!(
            "[[server]]\nid = \"demo\"\ntype = \"remote\"\n{fields}\n"
        ))
    }

    const TOKEN_VAR: &str = "[[server.env]]\nname = \"TOKEN\"\n";

    #[test]
    fn remote_entries_are_parsed_and_need_no_installing() {
        let catalog = entry("url = \"https://example.com/mcp\"\nauth = \"oauth\"").unwrap();
        let server = catalog.get("demo").unwrap();
        assert_eq!(server.server_type(), ServerType::Remote);
        let remote = server.remote().unwrap();
        assert_eq!(remote.url.as_str(), "https://example.com/mcp");
        assert_eq!(remote.auth, RemoteAuth::Oauth);
        assert!(remote.from_catalog);
        assert_eq!(catalog.local_servers().count(), 0);
    }

    #[test]
    fn fields_of_the_other_type_are_refused() {
        for field in [
            "mode = \"stdio\"",
            "runtime = \"bun\"",
            "package = \"demo@1.0.0\"",
            "bin = \"demo\"",
            "bin_args = []",
            "http = { port_env = \"PORT\" }",
        ] {
            let error = entry(&format!("url = \"https://example.com\"\n{field}")).unwrap_err();
            assert!(error.to_string().contains("can't have"), "{field}: {error}");
        }

        let local = "[[server]]\nid = \"demo\"\nmode = \"stdio\"\nruntime = \"bun\"\n\
                     package = \"demo@1.0.0\"\n";
        assert!(Catalog::parse(local).is_ok());
        for field in [
            "url = \"https://example.com\"",
            "auth = \"none\"",
            "headers = {}",
        ] {
            assert!(
                Catalog::parse(&format!("{local}{field}")).is_err(),
                "{field}"
            );
        }
        assert!(entry("").is_err());
    }

    #[test]
    fn urls_are_checked() {
        for url in [
            "https://example.com",
            "http://10.0.0.5:8000/mcp",
            "https://example.com/mcp?workspace=1",
        ] {
            assert!(entry(&format!("url = \"{url}\"")).is_ok(), "{url}");
        }
        for url in [
            "example.com",
            "ftp://example.com",
            "https://user:pass@example.com",
            "https://example.com/#part",
        ] {
            assert!(entry(&format!("url = \"{url}\"")).is_err(), "{url}");
        }
    }

    #[test]
    fn the_hub_itself_is_recognized() {
        let is_hub = |url: &str, public_url: &str| {
            let catalog = entry(&format!("url = \"{url}\"")).unwrap();
            catalog.check_remotes(&public_url.parse().unwrap()).is_err()
        };
        assert!(is_hub(
            "https://hub.example.com/mcp/x",
            "https://hub.example.com"
        ));
        assert!(is_hub(
            "https://HUB.example.com:443/",
            "https://hub.example.com"
        ));
        assert!(is_hub(
            "http://localhost:8080/mcp/x",
            "http://localhost:8080"
        ));
        assert!(!is_hub("https://example.com/", "https://hub.example.com"));
    }

    #[test]
    fn headers_carry_every_var_and_nothing_the_hub_sets() {
        let with_header = |header: &str, auth: &str| {
            entry(&format!(
                "url = \"https://example.com\"\nauth = \"{auth}\"\n\
                 headers = {{ {header} = \"Bearer {{TOKEN}}\" }}\n{TOKEN_VAR}"
            ))
        };
        assert!(with_header("Authorization", "none").is_ok());
        assert!(with_header("X-Api-Key", "oauth").is_ok());
        assert!(with_header("Authorization", "oauth").is_err());
        for header in ["Accept", "Content-Type", "Cookie", "Mcp-Name", "Host"] {
            assert!(with_header(header, "none").is_err(), "{header}");
        }
        assert!(entry(&format!("url = \"https://example.com\"\n{TOKEN_VAR}")).is_err());
    }

    #[test]
    fn a_pasted_url_is_held_to_stricter_rules() {
        let custom = |url: &str| {
            CustomServer::Remote(CustomRemote {
                url: url.to_owned(),
                auth: RemoteAuth::None,
                headers: BTreeMap::new(),
                env: Vec::new(),
            })
        };
        assert!(custom("https://example.com/mcp").validate().is_ok());
        assert!(
            custom("https://example.com/mcp?api_key=1")
                .validate()
                .is_err()
        );
        assert!(custom("https://user@example.com/mcp").validate().is_err());
        let long = format!("https://example.com/{}", "a".repeat(MAX_CUSTOM_TEXT_BYTES));
        assert!(custom(&long).validate().is_err());

        let server = custom("https://example.com/mcp").to_template(7).unwrap();
        assert!(!server.remote().unwrap().from_catalog);
    }
}
