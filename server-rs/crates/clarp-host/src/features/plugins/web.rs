//! Read public text pages for providers whose page requests run on the Host.
//! The HTTP client connects to the exact addresses checked by this resolver.
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::Url;

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && matches!(b, 18 | 19))
                || (a == 192 && matches!((b, c), (0, 0) | (88, 99))))
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..0x4000).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b < 0x0200 || b == 0x0db8))
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}
fn local_addresses() -> Result<Vec<IpAddr>, ureq::Error> {
    let interfaces = nix::ifaddrs::getifaddrs().map_err(|_| ureq::Error::HostNotFound)?;
    Ok(interfaces
        .filter_map(|interface| {
            let addr = interface.address?;
            addr.as_sockaddr_in()
                .map(|v| IpAddr::V4(v.ip()))
                .or_else(|| addr.as_sockaddr_in6().map(|v| IpAddr::V6(v.ip())))
        })
        .collect())
}
fn permitted(addresses: &[SocketAddr], local: &[IpAddr]) -> bool {
    !addresses.is_empty()
        && addresses
            .iter()
            .all(|addr| public(addr.ip()) && !local.contains(&addr.ip()))
}
#[derive(Debug)]
struct Public<R>(R);

impl<R: Resolver> Resolver for Public<R> {
    fn resolve(
        &self,
        uri: &http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addresses = self.0.resolve(uri, config, timeout)?;
        if !permitted(&addresses, &local_addresses()?) {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(addresses)
    }
}
fn agent(resolver: impl Resolver) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(15)))
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build();
    ureq::Agent::with_parts(config, DefaultConnector::new(), Public(resolver))
}
fn page_url(value: &str) -> Option<Url> {
    let mut url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    match url.host()? {
        url::Host::Domain(name) if name.contains('.') && !name.ends_with(".local") => {}
        url::Host::Ipv4(v) if public(IpAddr::V4(v)) => {}
        url::Host::Ipv6(v) if public(IpAddr::V6(v)) => {}
        _ => return None,
    }
    url.set_fragment(None);
    Some(url)
}
fn redirect(base: &Url, location: &str) -> Option<Url> {
    page_url(base.join(location).ok()?.as_str())
}
fn page(value: &str) -> Option<String> {
    let mut url = page_url(value)?;
    for _ in 0..=8 {
        let mut response = agent(DefaultResolver::default())
            .get(url.as_str())
            .call()
            .ok()?;
        if response.status().is_redirection() {
            url = redirect(&url, response.headers().get("location")?.to_str().ok()?)?;
            continue;
        }
        if !response.status().is_success() {
            return None;
        }
        let kind = response
            .headers()
            .get("content-type")?
            .to_str()
            .ok()?
            .split(';')
            .next()?
            .trim();
        if !kind.starts_with("text/")
            && !matches!(kind, "application/json" | "application/xhtml+xml")
        {
            return None;
        }
        return response
            .body_mut()
            .with_config()
            .limit(128 * 1024)
            .read_to_string()
            .ok();
    }
    None
}

pub(super) async fn read(value: String) -> Option<String> {
    tokio::task::spawn_blocking(move || page(&value))
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
#[path = "web_tests.rs"]
#[allow(clippy::unwrap_used)]
mod tests;
