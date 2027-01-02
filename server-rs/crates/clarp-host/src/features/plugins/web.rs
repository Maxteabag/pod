//! Read public text pages for providers whose page requests run on the Host.
//! The HTTP client connects to the exact addresses checked by this resolver.
use std::io::Read;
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
struct Network {
    ip: IpAddr,
    mask: Option<IpAddr>,
}
impl Network {
    fn new(ip: IpAddr, mask: Option<IpAddr>) -> Self {
        Self { ip, mask }
    }
    fn contains(&self, other: IpAddr) -> bool {
        match (self.ip, self.mask, other) {
            (IpAddr::V4(ip), Some(IpAddr::V4(mask)), IpAddr::V4(v)) => {
                (u32::from(ip) ^ u32::from(v)) & u32::from(mask) == 0
            }
            (IpAddr::V6(ip), Some(IpAddr::V6(mask)), IpAddr::V6(v)) => {
                (u128::from(ip) ^ u128::from(v)) & u128::from(mask) == 0
            }
            _ => self.ip == other,
        }
    }
}
fn local_addresses() -> Result<Vec<Network>, ureq::Error> {
    let interfaces = nix::ifaddrs::getifaddrs().map_err(|_| ureq::Error::HostNotFound)?;
    let ip = |addr: nix::sys::socket::SockaddrStorage| {
        addr.as_sockaddr_in()
            .map(|v| IpAddr::V4(v.ip()))
            .or_else(|| addr.as_sockaddr_in6().map(|v| IpAddr::V6(v.ip())))
    };
    let mut local = Vec::new();
    for interface in interfaces {
        if let Some(addr) = interface.address.and_then(ip) {
            local.push(Network::new(addr, interface.netmask.and_then(ip)));
        }
        if let Some(peer) = interface.destination.and_then(ip) {
            local.push(Network::new(peer, None));
        }
    }
    Ok(local)
}
fn permitted(addresses: &[SocketAddr], local: &[Network]) -> bool {
    !addresses.is_empty()
        && addresses
            .iter()
            .all(|addr| public(addr.ip()) && !local.iter().any(|net| net.contains(addr.ip())))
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
pub(super) struct Page {
    pub site: String,
    pub text: String,
    pub cut: bool,
}

fn visible(html: &[u8]) -> String {
    use html5gum::{DefaultEmitter, Token, Tokenizer};
    let mut emitter = DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    let mut hidden = None;
    let mut out = String::new();
    for token in Tokenizer::new_with_emitter(html, emitter).flatten() {
        match token {
            Token::StartTag(t)
                if hidden.is_none()
                    && matches!(
                        t.name.as_slice(),
                        b"script" | b"style" | b"noscript" | b"template"
                    ) =>
            {
                hidden = Some(t.name)
            }
            Token::EndTag(t) if hidden.as_ref() == Some(&t.name) => hidden = None,
            Token::String(text) if hidden.is_none() => {
                for word in String::from_utf8_lossy(&text.value).split_whitespace() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(word);
                }
            }
            _ => {}
        }
    }
    out
}

fn body(input: impl Read, html: bool) -> Option<(String, bool)> {
    // Bound the raw allocation before parsing, separately from the reader's
    // remaining context. Retain a prefix even for a stream without an end.
    const MEMORY: usize = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    let read = input.take((MEMORY + 1) as u64).read_to_end(&mut bytes);
    if read.is_err() && bytes.is_empty() {
        return None;
    }
    let cut = read.is_err() || bytes.len() > MEMORY;
    bytes.truncate(MEMORY);
    let text = if html {
        visible(&bytes)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Some((text, cut))
}

fn page(value: &str) -> Option<Page> {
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
        let html = matches!(kind, "text/html" | "application/xhtml+xml");
        let (text, cut) = body(response.body_mut().as_reader(), html)?;
        return Some(Page {
            site: url.host_str()?.to_owned(),
            text,
            cut,
        });
    }
    None
}

pub(super) async fn read(value: String) -> Option<Page> {
    tokio::task::spawn_blocking(move || page(&value))
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
#[path = "web_tests.rs"]
#[allow(clippy::unwrap_used)]
mod tests;
