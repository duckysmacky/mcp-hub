//! The hub's own HTTP connections to remote servers and their login services.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use reqwest::{
    Client, Method, RequestBuilder,
    dns::{Addrs, Name, Resolve, Resolving},
    redirect::Policy,
};
use url::Url;

use crate::{
    config::NetworkSettings,
    net_guard::{self, NetGuardError},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// `net_guard` allows the host's own addresses on the web ports only. A resolver isn't told
/// the port, so there is one client for each case.
const WEB_PORT: u16 = 443;
const OTHER_PORT: u16 = 1;

pub struct Outbound {
    rules: Arc<NetworkSettings>,
    /// For addresses the operator wrote in the catalog. Goes anywhere.
    unchecked: Client,
    checked_web: Client,
    checked_other: Client,
}

impl Outbound {
    pub fn new(rules: &NetworkSettings) -> Self {
        let rules = Arc::new(rules.clone());
        let checked = |port| {
            build(Client::builder().dns_resolver(Arc::new(CheckedResolver {
                rules: rules.clone(),
                port,
            })))
        };
        Self {
            unchecked: build(Client::builder()),
            checked_web: checked(WEB_PORT),
            checked_other: checked(OTHER_PORT),
            rules,
        }
    }

    pub fn allows_http(&self) -> bool {
        self.rules.allow_http_urls
    }

    /// Starts a request. Everything but `trusted`'s own origin has to pass `net_guard`, on the
    /// very address that gets connected to, so DNS rebinding can't get around it.
    pub fn request(
        &self,
        method: Method,
        url: &Url,
        trusted: Option<&Url>,
    ) -> Result<RequestBuilder, NetGuardError> {
        if trusted.is_some_and(|trusted| trusted.origin() == url.origin()) {
            return Ok(self.unchecked.request(method, url.clone()));
        }
        // An address in the URL never reaches a resolver, so it's checked here.
        net_guard::check_without_resolving(url, &self.rules)?;
        let client = match url.port_or_known_default() {
            Some(80 | 443) => &self.checked_web,
            _ => &self.checked_other,
        };
        Ok(client.request(method, url.clone()))
    }
}

fn build(builder: reqwest::ClientBuilder) -> Client {
    builder
        // A redirect must never carry credentials anywhere else.
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .expect("only fixed settings are used, and they are valid")
}

struct CheckedResolver {
    rules: Arc<NetworkSettings>,
    port: u16,
}

impl Resolve for CheckedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let (rules, port) = (self.rules.clone(), self.port);
        Box::pin(async move {
            let addresses = net_guard::resolve_checked(name.as_str(), port, &rules).await?;
            // Port 0 lets the URL's own port apply.
            let addresses: Addrs = Box::new(
                addresses
                    .into_iter()
                    .map(|address| SocketAddr::new(address, 0)),
            );
            Ok(addresses)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn listener() -> (tokio::net::TcpListener, u16) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    fn http_allowed() -> NetworkSettings {
        NetworkSettings {
            allow_http_urls: true,
            ..NetworkSettings::default()
        }
    }

    #[tokio::test]
    async fn names_resolving_to_internal_addresses_are_never_connected_to() {
        let (listener, port) = listener().await;
        let outbound = Outbound::new(&http_allowed());
        let url: Url = format!("http://localhost:{port}/").parse().unwrap();

        let sent = outbound.request(Method::GET, &url, None).unwrap().send();
        assert!(sent.await.is_err());
        let connection = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
        assert!(connection.is_err(), "the hub connected anyway");
    }

    #[test]
    fn addresses_and_plain_http_are_refused_before_sending() {
        let outbound = Outbound::new(&NetworkSettings::default());
        let refusal = |url: &str| {
            outbound
                .request(Method::GET, &url.parse().unwrap(), None)
                .err()
        };
        assert_eq!(
            refusal("https://127.0.0.1/"),
            Some(NetGuardError::InternalAddress)
        );
        assert_eq!(
            refusal("https://[::1]/"),
            Some(NetGuardError::InternalAddress)
        );
        assert_eq!(
            refusal("http://example.com/"),
            Some(NetGuardError::HttpNotAllowed)
        );
        assert_eq!(refusal("https://example.com/"), None);
    }

    #[test]
    fn only_the_trusted_origin_itself_skips_the_check() {
        let outbound = Outbound::new(&NetworkSettings::default());
        let trusted: Url = "http://10.0.0.5:8000/mcp".parse().unwrap();
        let request =
            |url: &str| outbound.request(Method::GET, &url.parse().unwrap(), Some(&trusted));
        assert!(request("http://10.0.0.5:8000/.well-known/x").is_ok());
        assert!(request("http://10.0.0.5:9000/").is_err());
        assert!(request("https://10.0.0.6/").is_err());
    }
}
