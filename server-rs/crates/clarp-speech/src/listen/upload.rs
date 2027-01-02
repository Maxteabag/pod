//! TCP below ureq's own CONNECT and rustls layers. Completing the last
//! write only means the kernel accepted it. Until the send queue empties,
//! bound a lack of progress, not the duration of a moving upload.
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, LazyBuffers, NextTimeout,
    RustlsConnector, ShutdownHandle, Transport,
};
use ureq::{Error, Timeout};

pub(super) const STALL: Duration = Duration::from_secs(30);
const SAMPLE: Duration = Duration::from_millis(200);

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn pending(stream: &TcpStream) -> Option<Progress> {
    use std::os::fd::AsRawFd;
    let queued = axum_socket_backpressure::os_sendq_bytes(stream.as_raw_fd()).ok()?;
    let sent = if queued > 0 {
        fast_talker::tcp::TcpInfo::of(stream)
            .ok()
            .and_then(|i| Some(i.bytes_sent?.saturating_sub(i.bytes_retransmitted?)))
    } else {
        None
    };
    Some(Progress { queued, sent })
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn pending(_: &TcpStream) -> Option<Progress> {
    None
}

#[derive(Clone, Copy, Debug)]
struct Progress {
    queued: u32,
    sent: Option<u64>,
}

impl Progress {
    fn advanced(self, old: Self) -> bool {
        self.queued < old.queued || self.sent.zip(old.sent).is_some_and(|(a, b)| a > b)
    }
}

#[derive(Debug, Default)]
struct Reply {
    draining: Option<(Progress, Instant)>,
    deadline: Option<Instant>,
}

impl Reply {
    fn next(
        &mut self,
        now: Instant,
        queued: Option<Progress>,
        wait: Duration,
    ) -> Result<Duration, Error> {
        if let Some(deadline) = self.deadline {
            return deadline
                .checked_duration_since(now)
                .filter(|d| !d.is_zero())
                .ok_or(Error::Timeout(Timeout::RecvResponse));
        }
        if let Some(left) = queued.filter(|n| n.queued > 0) {
            let (previous, since) = self.draining.get_or_insert((left, now));
            if left.advanced(*previous) {
                *since = now;
                *previous = left;
            }
            let remaining = STALL.saturating_sub(now.duration_since(*since));
            if remaining.is_zero() {
                return Err(Error::Timeout(Timeout::PerWrite));
            }
            return Ok(remaining.min(SAMPLE));
        }
        // With no queue counter, allow another write-stall interval for
        // the buffered tail. Incoming data always wakes the socket at once.
        let budget = if queued.is_none() {
            wait + wait.min(STALL)
        } else {
            wait
        };
        self.deadline = Some(now + budget);
        Ok(budget)
    }
}

pub(super) fn connector() -> impl Connector {
    ().chain(ConnectProxyConnector::default())
        .chain(UploadTcp)
        .chain(RustlsConnector::default())
}

#[derive(Debug)]
struct UploadTcp;

impl<In: Transport> Connector<In> for UploadTcp {
    type Out = Box<dyn Transport>;
    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        if let Some(tunnel) = chained {
            return Ok(Some(Box::new(tunnel)));
        }
        // CONNECT returns a tunnel above, including TLS to the proxy.
        // Like ureq without socks-proxy, ignore an unsupported SOCKS
        // setting inherited from the environment. Never bypass a proxy
        // explicitly required by the caller.
        if details.config.proxy().is_some_and(|p| {
            !p.is_from_env()
                && !p.is_no_proxy(details.uri)
                && !matches!(
                    p.protocol(),
                    ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https
                )
        }) {
            return Err(Error::InvalidProxyUrl);
        }
        let start = Instant::now();
        let mut last = Error::HostNotFound;
        for (i, addr) in details.addrs.iter().enumerate() {
            let result = match details.timeout.not_zero() {
                Some(total) => {
                    let left = total.saturating_sub(start.elapsed());
                    if left.is_zero() {
                        return Err(Error::Timeout(details.timeout.reason));
                    }
                    let slice = if i + 1 == details.addrs.len() {
                        left
                    } else {
                        left / 2
                    };
                    TcpStream::connect_timeout(addr, slice.max(Duration::from_millis(1)))
                }
                None => TcpStream::connect(addr),
            };
            let stream = match result {
                Ok(s) => s,
                Err(e) => {
                    last = io_error(e, Timeout::Connect);
                    continue;
                }
            };
            stream.set_nodelay(details.config.no_delay())?;
            let socket = Arc::new(stream);
            (details.register_shutdown)(
                Arc::downgrade(&socket) as std::sync::Weak<dyn ShutdownHandle>
            )?;
            let buffers = LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            );
            return Ok(Some(Box::new(Wire {
                socket,
                buffers,
                reply: Reply::default(),
            })));
        }
        Err(last)
    }
}

struct Wire {
    socket: Arc<TcpStream>,
    buffers: LazyBuffers,
    reply: Reply,
}

impl std::fmt::Debug for Wire {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("speech TCP")
    }
}

fn expired(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn io_error(e: io::Error, reason: Timeout) -> Error {
    if expired(&e) {
        Error::Timeout(reason)
    } else {
        Error::Io(e)
    }
}

impl Transport for Wire {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let t = timeout.for_write();
        if t.after.is_zero() {
            return Err(Error::Timeout(t.reason));
        }
        let mut socket = &*self.socket;
        let mut bytes = &self.buffers.output()[..amount];
        let mut since = Instant::now();
        while !bytes.is_empty() {
            let budget = t.not_zero().map(|d| d.saturating_sub(since.elapsed()));
            if budget.is_some_and(|d| d.is_zero()) {
                return Err(Error::Timeout(t.reason));
            }
            socket.set_write_timeout(budget)?;
            let queued = pending(socket);
            match socket.write(bytes) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e)
                    if expired(&e)
                        && t.reason == Timeout::PerWrite
                        && queued
                            .zip(pending(socket))
                            .is_some_and(|(before, after)| after.advanced(before)) => {}
                Err(e) => return Err(io_error(e, t.reason)),
            }
            // Only the upload's idle timeout restarts on progress. Do not
            // renew a global, proxy, or TLS handshake deadline.
            if t.reason == Timeout::PerWrite {
                since = Instant::now();
            }
        }
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        if timeout.after.is_zero() {
            return Err(Error::Timeout(timeout.reason));
        }
        let mut socket = &*self.socket;
        // Only batch requests set a per-read allowance with no aggregate
        // deadline. CONNECT, request headers and response bodies retain
        // their own phase budgets. Enforce one deadline across header reads.
        let batch = timeout
            .per_read
            .filter(|_| timeout.after.is_not_happening());
        let start = Instant::now();
        let n = loop {
            let wait = if let Some(budget) = batch {
                Some(self.reply.next(Instant::now(), pending(socket), *budget)?)
            } else {
                let remaining = timeout
                    .not_zero()
                    .map(|d| d.saturating_sub(start.elapsed()));
                if remaining.is_some_and(|d| d.is_zero()) {
                    return Err(Error::Timeout(timeout.reason));
                }
                remaining
            };
            if let Err(error) = socket.set_read_timeout(wait) {
                // Darwin can reject timeout updates after a peer closes
                // with a reply already buffered. Read that reply or EOF.
                if !cfg!(target_os = "macos") || error.kind() != io::ErrorKind::InvalidInput {
                    return Err(error.into());
                }
            }
            match socket.read(self.buffers.input_append_buf()) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if batch.is_some() && expired(&e) => continue,
                Err(e) => return Err(io_error(e, timeout.reason)),
            }
        };
        // A TLS session ticket is also input. Only an empty send queue
        // starts the reply clock, even if the peer writes during the upload.
        self.buffers.input_appended(n);
        Ok(n > 0)
    }

    fn is_open(&mut self) -> bool {
        self.reply = Reply::default();
        let s = &self.socket;
        if s.set_nonblocking(true).is_err() {
            return false;
        }
        let idle = s
            .peek(&mut [0; 1])
            .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock);
        s.set_nonblocking(false).is_ok() && idle
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Under TLS one read of a record is many reads here, each with what is left of the limit.
    /// A side that keeps sending must not carry it past the limit.
    #[test]
    fn a_limit_that_is_over_ends_although_bytes_are_there() {
        let door = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(door.local_addr().unwrap()).unwrap();
        let (mut far, _) = door.accept().unwrap();
        far.write_all(b"x").unwrap();
        let mut wire = Wire {
            socket: Arc::new(near),
            buffers: LazyBuffers::new(1024, 1024),
            reply: Reply::default(),
        };
        let over = NextTimeout {
            after: Duration::ZERO.into(),
            reason: Timeout::Connect,
            ..NextTimeout::default()
        };
        let read = wire.await_input(over);
        assert!(
            matches!(read, Err(Error::Timeout(Timeout::Connect))),
            "a read past the limit: {read:?}"
        );
        let sent = wire.transmit_output(1, over);
        assert!(
            matches!(sent, Err(Error::Timeout(Timeout::Connect))),
            "a write past the limit: {sent:?}"
        );
    }

    fn queued(bytes: u32) -> Option<Progress> {
        Some(Progress {
            queued: bytes,
            sent: None,
        })
    }

    #[test]
    fn a_new_transmission_counts_even_before_an_ack() {
        let start = Instant::now();
        let mut reply = Reply::default();
        for t in [0, 20, 40, 60] {
            let progress = Progress {
                queued: 300,
                sent: Some(t),
            };
            assert!(
                reply
                    .next(start + Duration::from_secs(t), Some(progress), STALL)
                    .is_ok()
            );
        }
    }

    #[test]
    fn a_moving_queue_is_not_a_silent_server() {
        let start = Instant::now();
        let mut reply = Reply::default();
        let wait = Duration::from_secs(30);
        // An upload taking many times the reply allowance. The last ACK
        // must still leave a full allowance, even across partial headers.
        for step in 0..20 {
            assert_eq!(
                reply
                    .next(
                        start + Duration::from_secs(step * 20),
                        queued(20 - step as u32),
                        wait
                    )
                    .unwrap(),
                SAMPLE
            );
        }
        let last = start + Duration::from_secs(400);
        assert_eq!(reply.next(last, queued(0), wait).unwrap(), wait);
        assert_eq!(
            reply
                .next(last + Duration::from_secs(29), queued(0), wait)
                .unwrap(),
            Duration::from_secs(1)
        );
        assert!(matches!(
            reply.next(last + wait, queued(0), wait),
            Err(Error::Timeout(Timeout::RecvResponse))
        ));
    }

    #[test]
    fn stalled_data_and_unknown_queue_both_end() {
        let start = Instant::now();
        let mut reply = Reply::default();
        reply.next(start, queued(100), STALL).unwrap();
        assert!(matches!(
            reply.next(start + STALL, queued(100), STALL),
            Err(Error::Timeout(Timeout::PerWrite))
        ));
        let mut unknown = Reply::default();
        let allowance = unknown.next(start, None, STALL).unwrap();
        assert!(allowance > STALL);
        assert!(matches!(
            unknown.next(start + allowance, None, STALL),
            Err(Error::Timeout(Timeout::RecvResponse))
        ));
    }
}
