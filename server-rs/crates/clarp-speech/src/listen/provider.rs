//! One audio send and the transport's proof that it could not have left.

use std::fmt;
use std::io::ErrorKind;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

use super::Observation;

#[derive(Debug)]
struct ResolveFailed(ureq::Error);

impl fmt::Display for ResolveFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for ResolveFailed {}

#[derive(Debug, Default)]
struct ProviderResolver(DefaultResolver);

impl Resolver for ProviderResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        // The standard resolver can return an undifferentiated I/O failure for DNS.
        // Keep the diagnostic and identify its phase before the transport sees it.
        self.0
            .resolve(uri, config, timeout)
            .map_err(|error| ureq::Error::Other(Box::new(ResolveFailed(error))))
    }
}

/// Shared HTTP client for speech-to-text providers: keeps `ProviderResolver` so DNS
/// failures prove no audio left the Host, while pooling keep-alive TCP/TLS connections
/// with `TCP_NODELAY` across clips. Callers set per-request timeouts via `.config()`.
pub(crate) fn shared_http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .no_delay(true)
            .max_idle_connections(32)
            .max_idle_connections_per_host(8)
            .max_idle_age(Duration::from_secs(60))
            .build();
        // A redirect would put an earlier send and a later connection failure in one result.
        speech_agent(config)
    })
}

/// Keep the caller's proxy, TLS and redirect policy. Managed speech uses
/// its own pool, separate from personal speech.
pub fn speech_agent(config: Config) -> ureq::Agent {
    if config.proxy().is_some_and(|p| {
        p.is_from_env()
            && !matches!(
                p.protocol(),
                ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https
            )
    }) {
        eprintln!(
            "clarp-host: speech does not support SOCKS from the environment, connecting directly"
        );
    }
    ureq::Agent::with_parts(
        config,
        super::upload::connector(),
        ProviderResolver::default(),
    )
}

fn log_retry() {
    eprintln!("clarp-host: speech_upload_retry cause=timeout");
}

impl Observation {
    pub fn timed_out(&self) -> bool {
        self.upload_timeout.load(Ordering::Relaxed)
    }

    pub(crate) fn note_timeout(&self) {
        self.upload_timeout.store(true, Ordering::Relaxed);
    }

    /// The Host carries this bit through its fallback sequence. A skipped
    /// engine, DNS failure or local hearing does not count as a repeat.
    pub fn record_retry(&self, previous: &mut bool) {
        if self.sent() {
            if *previous {
                log_retry();
            }
            *previous = self.timed_out();
        }
    }

    pub(crate) fn send_http<T>(
        &self,
        send: impl FnOnce() -> Result<T, ureq::Error>,
    ) -> Result<T, ureq::Error> {
        let result = self.sending_audio(send, |error| match error {
            ureq::Error::HostNotFound => true,
            ureq::Error::Io(error) => error.kind() == ErrorKind::ConnectionRefused,
            ureq::Error::Other(error) => error.is::<ResolveFailed>(),
            _ => false,
        });
        // Parallel pieces share this observation. Only the caller knows
        // whether the next upload is a retry or a different piece.
        let timeout = matches!(
            &result,
            Err(ureq::Error::Timeout(
                ureq::Timeout::RecvResponse | ureq::Timeout::SendBody | ureq::Timeout::PerWrite
            ))
        );
        if timeout {
            self.note_timeout();
        }
        result
    }

    pub(crate) fn send_socket(
        &self,
        send: impl FnOnce() -> Result<(), tungstenite::Error>,
    ) -> Result<(), tungstenite::Error> {
        self.sending_audio(send, |error| {
            matches!(error, tungstenite::Error::Io(error) if error.kind() == ErrorKind::ConnectionRefused)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::Ordering;

    #[test]
    fn only_a_repeat_upload_consumes_a_timeout() {
        let first = Observation::default();
        let mut retry = false;
        assert!(
            first
                .send_http(|| Err::<(), _>(ureq::Error::Timeout(ureq::Timeout::RecvResponse)))
                .is_err()
        );
        // Another piece in the same observation is no retry, and its
        // success must not hide the first piece's timeout from fallback.
        assert!(first.send_http(|| Ok(())).is_ok());
        first.record_retry(&mut retry);
        assert!(retry);
        let skipped = Observation::default();
        assert!(
            skipped
                .send_http(|| Err::<(), _>(ureq::Error::HostNotFound))
                .is_err()
        );
        skipped.record_retry(&mut retry);
        assert!(retry);
        let next = Observation::default();
        assert!(next.send_http(|| Ok(())).is_ok());
        next.record_retry(&mut retry);
        assert!(!retry);
        let connect = Observation::default();
        assert!(
            connect
                .send_http(|| Err::<(), _>(ureq::Error::Timeout(ureq::Timeout::Connect)))
                .is_err()
        );
        assert!(!connect.timed_out());
    }

    #[test]
    fn a_later_pre_send_failure_does_not_erase_an_earlier_send() {
        let observation = Observation::default();
        let not_resolved = || {
            ureq::Error::Other(Box::new(ResolveFailed(ureq::Error::Io(
                std::io::Error::other("resolver detail"),
            ))))
        };
        for error in [
            ureq::Error::HostNotFound,
            not_resolved(),
            ureq::Error::Io(ErrorKind::ConnectionRefused.into()),
        ] {
            assert!(observation.send_http(|| Err::<(), _>(error)).is_err());
            assert!(!observation.sent());
        }
        // A timeout after the request starts is ambiguous. Once any piece might have
        // left, a failed resolution on a later piece cannot reopen the provider.
        let unknown = ureq::Error::Io(ErrorKind::TimedOut.into());
        assert!(observation.send_http(|| Err::<(), _>(unknown)).is_err());
        assert!(
            observation
                .send_http(|| Err::<(), _>(not_resolved()))
                .is_err()
        );
        assert!(observation.sent());
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn overlapping_sends_and_refusals_match_the_reference_count() {
        let vectors: Value = serde_json::from_str(include_str!(
            "../../../clarp-kernel/tests/fixtures/provider-once-vectors.json"
        ))
        .unwrap();
        let outcome = |name: &Value| match name.as_str().unwrap() {
            "ok" => Ok(()),
            "refused" => Err(ureq::Error::Io(ErrorKind::ConnectionRefused.into())),
            "dns" => Err(ureq::Error::HostNotFound),
            "timeout" => Err(ureq::Error::Io(ErrorKind::TimedOut.into())),
            other => panic!("unknown fixture outcome {other}"),
        };
        for case in vectors["send_counts"].as_array().unwrap() {
            let observed = Observation::default();
            let read = || observed.sends.load(Ordering::Relaxed);
            let mut counts = vec![read()];
            let _ = observed.send_http(|| {
                counts.push(read());
                let _ = observed.send_http(|| {
                    counts.push(read());
                    outcome(&case["inner"])
                });
                counts.push(read());
                outcome(&case["outer"])
            });
            counts.push(read());
            assert_eq!(json!(counts), case["counts"], "{case}");
            assert_eq!(json!(observed.sent()), case["sent"], "{case}");
        }
    }
}
