use super::*;

#[test]
fn accepts_only_public_page_destinations() {
    let public = "93.184.216.34:443".parse().unwrap();
    assert!(permitted(&[public]));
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
        assert!(!permitted(&[ip]));
        assert!(!permitted(&[public, ip]));
    }
    assert!(!permitted(&[]));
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
