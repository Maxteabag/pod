use super::*;

#[test]
fn accepts_only_public_page_destinations() {
    let public = "93.184.216.34:443".parse().unwrap();
    assert!(permitted(&[public], &[]));
    for addr in [
        "127.0.0.1:443",
        "10.0.0.1:443",
        "192.168.1.1:443",
        "169.254.1.2:443",
        "100.100.100.100:443",
        "[::1]:443",
        "[::ffff:127.0.0.1]:443",
        "[fc00::1]:443",
        "[fe80::1]:443",
    ] {
        let ip = addr.parse().unwrap();
        assert!(!permitted(&[ip], &[]));
        assert!(!permitted(&[public, ip], &[]));
    }
    assert!(!permitted(&[], &[]));
    assert!(page_url("https://example.org/page").is_some());
    assert!(page_url("https://name@example.org/").is_none());
    assert!(page_url("file:///invalid").is_none());
}

#[test]
fn resolved_addresses_are_checked_for_each_request() {
    use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
    use ureq::unversioned::transport::NextTimeout;
    #[derive(Debug)]
    struct Fixture;
    impl Resolver for Fixture {
        fn resolve(
            &self,
            uri: &http::Uri,
            _: &ureq::config::Config,
            _: NextTimeout,
        ) -> Result<ResolvedSocketAddrs, ureq::Error> {
            assert_eq!(uri.host(), Some("fixture.invalid"));
            let mut list = self.empty();
            list.push("127.0.0.1:443".parse().unwrap());
            Ok(list)
        }
    }
    assert!(matches!(
        agent(Fixture).get("https://fixture.invalid/").call(),
        Err(ureq::Error::HostNotFound)
    ));
}

#[test]
fn a_public_address_assigned_to_this_computer_is_not_a_page_destination() {
    let first = "93.184.216.34:443".parse::<SocketAddr>().unwrap();
    let second = "[2606:2800:220:1:248:1893:25c8:1946]:443"
        .parse::<SocketAddr>()
        .unwrap();
    let both = [first, second];
    assert!(permitted(&both, &[]));
    assert!(!permitted(&both, &[Network::new(first.ip(), None)]));
    assert!(!permitted(&both, &[Network::new(second.ip(), None)]));
    for bad in [
        "[::ffff:192.168.1.1]:443",
        "[fd7a:115c:a1e0::1]:80",
        "[ff02::1]:80",
        "224.0.0.1:443",
        "[64:ff9b::7f00:1]:443",
    ] {
        assert!(!permitted(&[bad.parse().unwrap()], &[]));
    }
}

#[test]
fn every_redirect_uses_the_same_url_policy() {
    let start = page_url("https://example.org/a").unwrap();
    assert_eq!(
        redirect(&start, "/b").unwrap().as_str(),
        "https://example.org/b"
    );
    for target in [
        "http://127.0.0.1/b",
        "//100.64.0.1/",
        "https://[::1]/",
        "https://x:y@example.org/",
        "file:///tmp/test",
    ] {
        assert!(redirect(&start, target).is_none());
    }
}

#[test]
fn rejects_own_public_prefixes_and_transition_addresses() {
    let local = [
        Network::new(
            "93.184.216.34".parse().unwrap(),
            Some("255.255.255.0".parse().unwrap()),
        ),
        Network::new(
            "2606:2800:220:1::2".parse().unwrap(),
            Some("ffff:ffff:ffff:ffff::".parse().unwrap()),
        ),
    ];
    for ip in [
        "93.184.216.1:80",
        "[2606:2800:220:1::1]:80",
        "[2002:7f00:1::1]:80",
        "[64:ff9b:1::1]:80",
    ] {
        assert!(!permitted(&[ip.parse().unwrap()], &local));
    }
    assert!(permitted(
        &["[2606:2800:220:2::1]:80".parse().unwrap()],
        &local
    ));
}

#[test]
fn a_large_html_page_returns_decoded_text_and_an_endless_body_returns_a_marked_prefix() {
    let markup = format!(
        "<script>{}</script><style>not text</style><p>Doors &amp; seats <b>18:35</b></p>",
        "let x = 1;".repeat(180_000)
    );
    let (text, cut) = body(markup.as_bytes(), true).unwrap();
    assert!(!cut);
    assert_eq!(text, "Doors & seats 18:35");
    let (text, cut) = body(std::io::repeat(b'x'), false).unwrap();
    assert!(cut);
    assert!(!text.is_empty());
    let (text, cut) = body("ø".repeat(100_000).as_bytes(), false).unwrap();
    assert_eq!(text.len(), 200_000);
    assert!(!cut);
}
