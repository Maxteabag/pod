//! One reader for all windows. A compositor roundtrip can stall, and
//! even a responsive compositor can hand us a pipe whose writer stalls.
//! Neither can hold up a copy, spawn more readers or block the UI.

mod native;

use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;
use wl_clipboard_rs::paste::{self, ClipboardType, MimeType, Seat};

use super::{Contents, Request, system_contents};

const TIMEOUT: Duration = Duration::from_secs(5);
type Job = (Request, Instant, oneshot::Sender<Contents>);

thread_local! {
    static READER: mpsc::SyncSender<Job> = start_reader(contents);
}

fn start_reader(load: impl Fn(Request, Instant) -> io::Result<Contents> + Send + 'static) -> mpsc::SyncSender<Job> {
    // Bound pending work even when a compositor stops answering entirely.
    let (send, receive) = mpsc::sync_channel::<Job>(8);
    let worker = std::thread::Builder::new()
        .name("clipboard-read".into())
        .spawn(move || {
            for (request, deadline, reply) in receive {
                if reply.is_closed() || Instant::now() >= deadline {
                    continue;
                }
                match load(request, deadline) {
                    Ok(value) if Instant::now() < deadline => {
                        let _ = reply.send(value);
                    }
                    Ok(_) => (),
                    Err(error) => eprintln!("clarp-slint: clipboard read failed: {error}"),
                }
            }
        });
    if let Err(error) = worker {
        eprintln!("clarp-slint: cannot start clipboard reader: {error}");
    }
    send
}

pub(super) fn read(request: Request, deliver: impl FnOnce(Contents) + 'static) {
    let (reply, result) = oneshot::channel();
    let job = (request, Instant::now() + TIMEOUT, reply);
    if let Err(error) = READER.with(|reader| reader.try_send(job)) {
        eprintln!("clarp-slint: cannot read clipboard: {error}");
        return;
    }
    if let Err(error) = slint::spawn_local(async move {
        if let Ok(contents) = result.await {
            deliver(contents);
        }
    }) {
        eprintln!("clarp-slint: cannot deliver clipboard: {error}");
    }
}

fn contents(request: Request, deadline: Instant) -> io::Result<Contents> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return Ok(system_contents(request));
    }
    // Use a single offer, even for a composer that accepts both formats.
    let mime = match request {
        Request::Text | Request::Primary => MimeType::Text,
        Request::Image => MimeType::Specific("image/png"),
        Request::ImageOrText => MimeType::TextWithPriority("image/png"),
    };
    let primary = request == Request::Primary;
    #[cfg(test)]
    if std::env::var_os("CLARP_TEST_CORE_OFFER").is_some() {
        return native::read(mime, primary, deadline).expect("native Wayland display");
    }
    let kind = if primary {
        ClipboardType::Primary
    } else {
        ClipboardType::Regular
    };
    let offer = paste::get_contents(kind, Seat::Unspecified, mime);
    let (pipe, mime) = match offer {
        Ok(offer) => offer,
        Err(paste::Error::NoMimeType | paste::Error::ClipboardEmpty) => return Ok(Contents::Empty),
        // Sandboxed or non-data-control compositor: use the focused
        // display connection, or the X selection for an XWayland window.
        Err(_) => return native::read(mime, primary, deadline).unwrap_or_else(|| Ok(system_contents(request))),
    };
    Ok(decode(&mime, transfer(pipe, deadline)?))
}

fn decode(mime: &str, bytes: Vec<u8>) -> Contents {
    if mime == "image/png" {
        if clarp_core::media::is_png(&bytes) {
            Contents::Image(bytes)
        } else {
            Contents::Empty
        }
    } else {
        String::from_utf8(bytes).map_or(Contents::Empty, Contents::Text)
    }
}

fn transfer(mut pipe: impl Read + AsRawFd, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut fd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let mut bytes = Vec::new();
    let mut chunk = [0; 16384];
    loop {
        let ms = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
        // SAFETY: one live pollfd, backed by our exclusively owned read end.
        let ready = unsafe { libc::poll(&mut fd, 1, ms) };
        if ready == 0 || ms == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        match pipe.read(&mut chunk)? {
            0 => return Ok(bytes),
            n => bytes.extend_from_slice(&chunk[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_stuck_offer_cannot_block_dispatch_or_deliver_an_expired_paste() {
        let (entered, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let reader = start_reader(move |_, _| {
            entered.send(()).unwrap();
            gate.recv().unwrap();
            Ok(Contents::Text("ready".into()))
        });
        let (reply, first) = oneshot::channel();
        reader
            .try_send((Request::ImageOrText, Instant::now() + TIMEOUT, reply))
            .unwrap();
        started.recv_timeout(TIMEOUT).unwrap();
        let (reply, late) = oneshot::channel();
        reader.try_send((Request::Text, Instant::now(), reply)).unwrap();
        drop(reader);
        release.send(()).unwrap();
        assert!(matches!(first.blocking_recv(), Ok(Contents::Text(text)) if text == "ready"));
        assert!(late.blocking_recv().is_err());
        assert!(matches!(
            started.recv_timeout(TIMEOUT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn stalled_owner_releases_the_pipe_and_never_delivers_partial_text() {
        let (read, mut write) = io::pipe().unwrap();
        write.write_all(b"partial").unwrap();
        assert_eq!(
            transfer(read, Instant::now() + Duration::from_millis(20))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(write.write(b"later").unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn repeated_transfers_drain_all_bytes_and_release_the_reader() {
        for index in 0..64 {
            let (read, mut write) = io::pipe().unwrap();
            let message = format!("å日 {index}");
            write.write_all(message.as_bytes()).unwrap();
            drop(write);
            assert_eq!(
                transfer(read, Instant::now() + Duration::from_secs(1)).unwrap(),
                message.as_bytes()
            );
        }
    }
}
