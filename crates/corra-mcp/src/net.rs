use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::{Attempt, Policy};
use url::{Host, Url};

use crate::error::{Error, Result};

const CONNECT: Duration = Duration::from_secs(10);
const SHORT_ANSWER: Duration = Duration::from_secs(30);
const MOST_REDIRECTS: usize = 3;

#[derive(Clone)]
pub(crate) struct Net {
    server: Url,
    pub(crate) typed: reqwest::Client,
    handed: reqwest::Client,
}

pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

impl Answer {
    pub(crate) fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

impl Net {
    pub(crate) fn new(server: Url) -> Result<Net> {
        let builder = || {
            reqwest::Client::builder()
                .connect_timeout(CONNECT)
                .redirect(Policy::custom(stay_on_the_server))
        };
        let build = |b: reqwest::ClientBuilder| b.build().map_err(|e| unreachable(&e));
        Ok(Net {
            server,
            typed: build(builder())?,
            handed: build(
                builder()
                    .timeout(SHORT_ANSWER)
                    .no_proxy()
                    .dns_resolver(Arc::new(PublicOnly)),
            )?,
        })
    }

    pub(crate) fn handed_url(&self, address: &str) -> Result<Url> {
        let blocked = |why: &str| Error::Blocked(format!("{why} ({})", bare(address)));
        let url = Url::parse(address).map_err(|_| blocked("it isn't an address"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(blocked("it carries a name or password"));
        }
        if self.at_home(&url) {
            return Ok(url);
        }
        if url.scheme() != "https" {
            return Err(blocked("it isn't https"));
        }
        let private = match url.host() {
            Some(Host::Ipv4(ip)) => !is_public(ip.into()),
            Some(Host::Ipv6(ip)) => !is_public(ip.into()),
            Some(Host::Domain(name)) => is_local_name(name),
            None => true,
        };
        if private {
            return Err(blocked("it's on a private network"));
        }
        Ok(url)
    }

    pub(crate) fn client_for(&self, url: &Url) -> &reqwest::Client {
        if self.at_home(url) {
            &self.typed
        } else {
            &self.handed
        }
    }

    fn at_home(&self, url: &Url) -> bool {
        let both_here = is_this_computer(url) && is_this_computer(&self.server);
        same_origin(url, &self.server) || (both_here && matches!(url.scheme(), "http" | "https"))
    }

    pub(crate) async fn knock(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response> {
        tokio::time::timeout(SHORT_ANSWER, request.send())
            .await
            .map_err(|_| Error::TimedOut)?
            .map_err(|e| unreachable(&e))
    }

    pub(crate) async fn send(
        &self,
        request: reqwest::RequestBuilder,
        most: usize,
    ) -> Result<Answer> {
        let exchange = async {
            let response = request.send().await.map_err(|e| unreachable(&e))?;
            let status = response.status().as_u16();
            let body = read(response, most).await?;
            Ok(Answer { status, body })
        };
        tokio::time::timeout(SHORT_ANSWER, exchange)
            .await
            .map_err(|_| Error::TimedOut)?
    }
}

async fn read(response: reqwest::Response, most: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|e| unreachable(&e))?;
        if body.len() + chunk.len() > most {
            return Err(Error::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(crate) fn unreachable(error: &reqwest::Error) -> Error {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = source {
        if let Some(Refused(name)) = e.downcast_ref::<Refused>() {
            return Error::Blocked(format!("it's on a private network ({name})"));
        }
        source = e.source();
    }
    if error.is_timeout() {
        return Error::TimedOut;
    }
    let what = if error.is_connect() {
        "no connection"
    } else if error.is_redirect() {
        "it sends requests on in circles"
    } else if error.is_builder() {
        "the request couldn't be made"
    } else {
        "the connection broke off"
    };
    Error::Unreachable(what.to_string())
}

fn stay_on_the_server(attempt: Attempt) -> reqwest::redirect::Action {
    let keeps_the_method = matches!(attempt.status().as_u16(), 307 | 308);
    let on_the_server = attempt
        .previous()
        .first()
        .is_some_and(|from| same_origin(from, attempt.url()));
    if keeps_the_method && on_the_server && attempt.previous().len() <= MOST_REDIRECTS {
        attempt.follow()
    } else {
        attempt.stop()
    }
}

pub(crate) fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host() == b.host()
        && a.port_or_known_default() == b.port_or_known_default()
}

pub(crate) fn bare(address: &str) -> String {
    Url::parse(address).map_or_else(
        |_| "unreadable".to_string(),
        |url| {
            let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
            let host = url.host_str().unwrap_or_default();
            format!("{}://{host}{port}{}", url.scheme(), url.path())
        },
    )
}

fn is_this_computer(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    }
}

fn is_local_name(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost"
        || [".localhost", ".local", ".internal", ".home.arpa"]
            .iter()
            .any(|end| name.ends_with(end))
}

pub async fn open_to_everyone(address: &str) -> bool {
    let Ok(url) = Url::parse(address) else {
        return false;
    };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return false;
    };
    let host = host.trim_matches(['[', ']']);
    let found = tokio::net::lookup_host((host, port)).await;
    url.scheme() == "https"
        && found.is_ok_and(|found| {
            let found: Vec<SocketAddr> = found.collect();
            !found.is_empty() && found.iter().all(|at| is_public(at.ip()))
        })
}

pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..20).contains(&b)))
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let parts = ip.segments();
    let embedded = |high: u16, low: u16| {
        let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
        Ipv4Addr::new(a, b, c, d)
    };
    match parts {
        [0, 0, 0, 0, 0, 0 | 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            is_public_v4(embedded(high, low))
        }
        [0x2002, high, low, ..] => is_public_v4(embedded(high, low)),
        [0x2001, 0xdb8, ..] | [0x2001, 0, ..] => false,
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0} is on a private network")]
struct Refused(String);

struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|found| is_public(found.ip()))
                .collect();
            if found.is_empty() {
                return Err(Refused(name.as_str().to_string()).into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(server: &str) -> Net {
        Net::new(Url::parse(server).unwrap()).unwrap()
    }

    #[test]
    fn a_server_cant_point_the_sign_in_at_a_private_or_plain_address() {
        let net = net("https://mcp.example.com/mcp");
        for address in [
            "http://auth.example.com/token",
            "https://127.0.0.1/token",
            "https://2130706433/token",
            "https://0x7f.1/token",
            "https://10.0.0.8/token",
            "https://192.168.1.1/token",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/token",
            "https://0.0.0.0/token",
            "https://[::1]/token",
            "https://[::ffff:10.0.0.1]/token",
            "https://[64:ff9b::a00:1]/token",
            "https://[fd00::1]/token",
            "https://[fe80::1]/token",
            "https://localhost/token",
            "https://hub.internal/token",
            "https://user:pass@auth.example.com/token",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(
                matches!(net.handed_url(address), Err(Error::Blocked(_))),
                "{address}"
            );
        }
        for address in [
            "https://auth.example.com/token",
            "https://1.1.1.1/token",
            "https://[2606:4700:4700::1111]/token",
        ] {
            assert!(net.handed_url(address).is_ok(), "{address}");
        }
    }

    #[test]
    fn a_server_at_home_may_sign_in_on_its_own_origin_and_no_further() {
        let in_the_house = net("http://192.168.1.5:8090/mcp");
        for (address, fine) in [
            ("http://192.168.1.5:8090/oauth/token", true),
            ("http://192.168.1.5:9000/oauth/token", false),
            ("http://192.168.1.1/admin", false),
            ("http://127.0.0.1:7810/", false),
            ("https://auth.example.com/token", true),
        ] {
            assert_eq!(in_the_house.handed_url(address).is_ok(), fine, "{address}");
        }
        let on_this_computer = net("http://127.0.0.1:8090/mcp");
        for (address, fine) in [
            ("http://localhost:9000/oauth/token", true),
            ("http://192.168.1.1/admin", false),
            ("ftp://localhost/", false),
        ] {
            assert_eq!(
                on_this_computer.handed_url(address).is_ok(),
                fine,
                "{address}"
            );
        }
    }

    #[tokio::test]
    async fn a_public_name_that_leads_to_a_private_address_is_refused_when_connecting() {
        let net = net("https://mcp.example.com/mcp");
        let url = Url::parse("https://localhost:9/").unwrap();
        let refused = net.send(net.handed.get(url), 10).await;
        assert!(matches!(refused, Err(Error::Blocked(_))));
    }
}
