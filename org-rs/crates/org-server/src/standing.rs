//! What the server holds for those who stand still: an answer that they do not take, or a request
//! whose end does not come. Of one of them that is a few megabytes, here and in the kernel, but
//! there may be any number. Once all of it is too much for the machine, whoever has stood still
//! longest is let go.
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::Request;
use axum::middleware::{from_fn, Next};
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use axum::Router;
use http_body::{Frame, SizeHint};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::net::{connect_unspec, shutdown, Shutdown};
use socket2::SockRef;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::io::{self, ErrorKind, IoSlice};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::task::{ready, Context, Poll, Waker};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncWrite, Interest, ReadBuf};
use tokio::net::TcpStream;

#[cfg(test)]
mod tests;

/// Where nobody says how much memory there is, as on the smallest machine.
const SMALLEST: usize = 1024 * 1024 * 1024;
/// Nothing waits in the kernel any more.
const ALL_TAKEN: u32 = 1;
/// So much of an answer waits in the kernel at most, beside what is on its way. Within one machine
/// it would take several times that, and it only asks for more once a third of it is gone: whoever
/// takes a little at a time would seem to stand still. With much less than this, they would get
/// little each time that a busy server comes back to them.
const WAITS: u32 = 512 * 1024;

/// The least that the container of this server may take, or its service, or what that is in. `own`
/// is how the kernel calls it.
fn limit(own: &str, read: impl Fn(&Path) -> Option<String>) -> Option<usize> {
    let all = Path::new("/sys/fs/cgroup");
    let own = own.lines().find_map(|line| line.strip_prefix("0::/"));
    let own = all.join(own.unwrap_or_default());
    let places = own.ancestors().take_while(|place| place.starts_with(all));
    let limits = places.filter_map(|place| read(&place.join("memory.max"))?.trim().parse().ok());
    limits.min()
}

/// A quarter of what the machine has, or of what this server may take of it.
pub fn most() -> usize {
    let read = |path: &Path| std::fs::read_to_string(path).ok();
    let own = read(Path::new("/proc/self/cgroup")).unwrap_or_default();
    let machine = read(Path::new("/proc/meminfo")).and_then(|text| {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))?;
        let kib: usize = line.trim().strip_suffix(" kB")?.parse().ok()?;
        Some(kib * 1024)
    });
    [limit(&own, read), machine]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(SMALLEST)
        / 4
}

/// What is held for one connection, and whether it stands still.
struct One {
    io: Weak<TcpStream>,
    bytes: usize,
    still: Option<Still>,
}

struct Still {
    since: Instant,
    /// What the other side has to do first: to take something, or to send something.
    until: PollFlags,
    /// What the kernel has for it.
    in_kernel: usize,
    waker: Waker,
}

/// Whether the other side has done it. The kernel knows at once. A busy server may come to see it
/// much later.
fn is_ready(io: &TcpStream, until: PollFlags) -> bool {
    let mut io = [PollFd::new(io, until)];
    poll(&mut io, Some(&Timespec::default())) != Ok(0)
}

/// Ends it in the kernel, with all that was not taken. Otherwise that would be kept and offered for
/// minutes yet.
fn let_go(io: &TcpStream) {
    let _ = io.set_zero_linger();
    let _ = connect_unspec(io);
}

fn was_let_go() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "stood still for too long")
}

/// Of every connection that was not let go.
#[derive(Default)]
struct All {
    bytes: usize,
    last: u64,
    ones: HashMap<u64, One>,
    still: BTreeSet<(Instant, u64)>,
}

impl All {
    fn gets_on(&mut self, id: u64) -> Option<Waker> {
        let still = self.ones.get_mut(&id)?.still.take()?;
        self.bytes -= still.in_kernel;
        self.still.remove(&(still.since, id));
        Some(still.waker)
    }

    fn remove(&mut self, id: u64) -> Option<Waker> {
        let waker = self.gets_on(id);
        self.bytes -= self.ones.remove(&id).map_or(0, |one| one.bytes);
        waker
    }

    /// Lets go whoever has stood still longest, and then the next, until it is no more than this.
    /// They are to be woken, and then find that they are not here any more.
    fn make_room(&mut self, most: usize) -> Vec<Waker> {
        let mut gone = Vec::new();
        while self.bytes > most {
            let Some(&(_, id)) = self.still.first() else {
                break;
            };
            let one = self.ones.get(&id);
            let io = one.and_then(|one| one.io.upgrade().zip(one.still.as_ref()));
            match io {
                Some((io, still)) if !is_ready(&io, still.until) => {
                    let_go(&io);
                    gone.extend(self.remove(id));
                }
                _ => drop(self.gets_on(id)),
            }
        }
        gone
    }
}

/// One connection, as its requests and its answers know it.
#[derive(Clone)]
struct Place {
    id: u64,
    most: usize,
    all: Arc<Mutex<All>>,
}

impl Place {
    fn all(&self) -> MutexGuard<'_, All> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts these bytes for as long as they are there. Where that is too much, others go.
    fn hold(&self, bytes: Bytes) -> Bytes {
        let gone = {
            let all = &mut *self.all();
            if let Some(one) = all.ones.get_mut(&self.id) {
                one.bytes += bytes.len();
                all.bytes += bytes.len();
            }
            all.make_room(self.most)
        };
        gone.into_iter().for_each(Waker::wake);
        let place = self.clone();
        Bytes::from_owner(Held { bytes, place })
    }

    /// It waits for this from the other side from now on, if it did not before. The answer is
    /// whether it may.
    fn stands(&self, until: PollFlags, in_kernel: usize, waker: &Waker) -> bool {
        let (gone, may) = {
            let all = &mut *self.all();
            let still = all.ones.get_mut(&self.id).map(|one| &mut one.still);
            match still {
                None => return false,
                Some(Some(still)) if still.until == until => {
                    still.waker.clone_from(waker);
                    return true;
                }
                Some(_) => drop(all.gets_on(self.id)),
            }
            let since = Instant::now();
            if let Some(one) = all.ones.get_mut(&self.id) {
                let waker = waker.clone();
                one.still = Some(Still {
                    since,
                    until,
                    in_kernel,
                    waker,
                });
            }
            all.still.insert((since, self.id));
            all.bytes += in_kernel;
            let gone = all.make_room(self.most);
            (gone, all.ones.contains_key(&self.id))
        };
        gone.into_iter().for_each(Waker::wake);
        may
    }

    fn gets_on(&self) {
        let _ = self.all().gets_on(self.id);
    }
}

/// Bytes that somebody is to take, or has sent.
struct Held {
    bytes: Bytes,
    place: Place,
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let all = &mut *self.place.all();
        if let Some(one) = all.ones.get_mut(&self.place.id) {
            one.bytes -= self.bytes.len();
            all.bytes -= self.bytes.len();
        }
    }
}

/// The body of a request or of an answer.
struct Counted {
    body: Body,
    place: Place,
    /// Whether the other side sends it.
    comes: bool,
}

impl HttpBody for Counted {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let frame = Pin::new(&mut self.body).poll_frame(cx);
        if self.comes && frame.is_pending() {
            return match self.place.stands(PollFlags::IN, 0, cx.waker()) {
                true => Poll::Pending,
                false => Poll::Ready(Some(Err(axum::Error::new(was_let_go())))),
            };
        }
        if self.comes {
            self.place.gets_on();
        }
        let hold = |bytes| self.place.hold(bytes);
        Poll::Ready(ready!(frame).map(|frame| Ok(frame?.map_data(hold))))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        // Nobody waits for the rest of it any more.
        if self.comes {
            self.place.gets_on();
        }
    }
}

async fn count(ConnectInfo(place): ConnectInfo<Place>, request: Request, next: Next) -> Response {
    let counted = |body, comes| {
        let place = place.clone();
        Body::new(Counted { body, place, comes })
    };
    let answer = next.run(request.map(|body| counted(body, true))).await;
    answer.map(|body| counted(body, false))
}

/// A connection of which it is known whether the other side takes what it is sent.
struct Connection {
    io: Arc<TcpStream>,
    place: Place,
    /// What the kernel was given, until all of it is taken.
    given: usize,
    stands: bool,
    /// The kernel is ready once less than this waits in it.
    ready_below: u32,
}

impl Connection {
    fn ready_below(&mut self, bytes: u32) -> io::Result<()> {
        if std::mem::replace(&mut self.ready_below, bytes) != bytes {
            #[cfg(target_os = "linux")]
            SockRef::from(&*self.io).set_tcp_notsent_lowat(bytes)?;
        }
        Ok(())
    }

    fn stands(&mut self, cx: &Context<'_>) -> io::Result<()> {
        // It needs half as much again for itself, and has no more than this.
        let most = SockRef::from(&*self.io).send_buffer_size();
        let in_kernel = (self.given / 2 * 3).min(most.unwrap_or(usize::MAX));
        self.stands = true;
        match self.place.stands(PollFlags::OUT, in_kernel, cx.waker()) {
            true => Ok(()),
            false => Err(was_let_go()),
        }
    }

    fn gets_on(&mut self) {
        if std::mem::take(&mut self.stands) {
            self.place.gets_on();
        }
    }

    /// Does this as soon as the kernel is ready.
    fn when_ready(
        &mut self,
        cx: &mut Context<'_>,
        act: impl Fn(&TcpStream) -> io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        while self.io.poll_write_ready(cx)?.is_ready() {
            match act(&self.io) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                done => {
                    self.gets_on();
                    return Poll::Ready(done);
                }
            }
        }
        self.stands(cx)?;
        Poll::Pending
    }

    fn send(
        &mut self,
        cx: &mut Context<'_>,
        send: impl Fn(&TcpStream) -> io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        self.ready_below(WAITS)?;
        let sent = ready!(self.when_ready(cx, send))?;
        self.given += sent;
        Poll::Ready(Ok(sent))
    }
}

/// Whether all is taken, asked in such a way that its task is woken when it is.
fn is_taken(io: &TcpStream) -> io::Result<usize> {
    io.try_io(Interest::WRITABLE, || match is_ready(io, PollFlags::OUT) {
        true => Ok(0),
        false => Err(ErrorKind::WouldBlock.into()),
    })
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.place.all().remove(self.place.id);
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        to: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            ready!(self.io.poll_read_ready(cx))?;
            match self.io.try_read_buf(to) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                read => return Poll::Ready(read.map(drop)),
            }
        }
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.send(cx, |io| io.try_write(bytes))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        parts: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.send(cx, |io| io.try_write_vectored(parts))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // The kernel has all of it now, and may have it for long yet.
        if self.given > 0 {
            self.ready_below(ALL_TAKEN)?;
            if is_ready(&self.io, PollFlags::OUT) {
                self.given = 0;
                self.gets_on();
            } else {
                self.stands(cx)?;
            }
        }
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Once it is closed the kernel goes on alone, and nobody could end that.
        if self.given > 0 {
            self.ready_below(ALL_TAKEN)?;
            ready!(self.when_ready(cx, is_taken))?;
        }
        Poll::Ready(shutdown(&self.io, Shutdown::Write).map_err(Into::into))
    }
}

struct Connections<L> {
    from: L,
    most: usize,
    all: Arc<Mutex<All>>,
}

impl<L: Listener<Io = TcpStream>> Listener for Connections<L> {
    type Io = Connection;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, from) = self.from.accept().await;
        let io = Arc::new(io);
        let mut place = Place {
            id: 0,
            most: self.most,
            all: self.all.clone(),
        };
        place.id = {
            let all = &mut *place.all();
            all.last += 1;
            let one = One {
                io: Arc::downgrade(&io),
                bytes: 0,
                still: None,
            };
            all.ones.insert(all.last, one);
            all.last
        };
        let connection = Connection {
            io,
            place,
            given: 0,
            stands: false,
            ready_below: 0,
        };
        (connection, from)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.from.local_addr()
    }
}

impl<L: Listener<Io = TcpStream>> Connected<IncomingStream<'_, Connections<L>>> for Place {
    fn connect_info(stream: IncomingStream<'_, Connections<L>>) -> Self {
        stream.io().place.clone()
    }
}

/// Serves the application until it is to stop, and holds no more than this for those who stand still.
pub async fn serve<L>(
    from: L,
    app: Router,
    most: usize,
    stop: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()>
where
    L: Listener<Io = TcpStream>,
    L::Addr: std::fmt::Debug,
{
    let all = Arc::default();
    let connections = Connections { from, most, all };
    let app = app.layer(from_fn(count));
    axum::serve(
        connections,
        app.into_make_service_with_connect_info::<Place>(),
    )
    .with_graceful_shutdown(stop)
    .await
}
