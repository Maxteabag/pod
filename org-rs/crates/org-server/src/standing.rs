//! What the server holds for those who stand still: an answer that they do not take, or a request
//! whose end does not come. Of one of them that is a few megabytes, but there may be any number.
//! Once all of it is too much for the machine, whoever has stood still longest is let go. Nobody
//! is who gets on, however slowly, before all those who do not.
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::Request;
use axum::middleware::{from_fn, Next};
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use axum::Router;
use http_body::{Frame, SizeHint};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::io::{self, ErrorKind, IoSlice};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{ready, Context, Poll, Waker};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Where nobody says how much memory there is, as on the smallest machine.
const SMALLEST: usize = 1024 * 1024 * 1024;

/// A quarter of what the machine has, or of what its container may take.
pub fn most() -> usize {
    let read = |path| std::fs::read_to_string(path).ok();
    let container = read("/sys/fs/cgroup/memory.max").and_then(|text| text.trim().parse().ok());
    let machine = read("/proc/meminfo").and_then(|text| {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))?;
        let kib: usize = line.trim().strip_suffix(" kB")?.parse().ok()?;
        Some(kib * 1024)
    });
    [container, machine]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(SMALLEST)
        / 4
}

/// What is held for one connection, and since when it has stood still, if it does.
#[derive(Default)]
struct One {
    bytes: usize,
    still: Option<(Instant, Waker)>,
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
    fn remove(&mut self, id: u64) -> Option<Waker> {
        let one = self.ones.remove(&id)?;
        self.bytes -= one.bytes;
        let (since, waker) = one.still?;
        self.still.remove(&(since, id));
        Some(waker)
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
        let mut gone = Vec::new();
        {
            let all = &mut *self.all();
            if let Some(one) = all.ones.get_mut(&self.id) {
                one.bytes += bytes.len();
                all.bytes += bytes.len();
            }
            while all.bytes > self.most {
                let Some(&(_, longest)) = all.still.first() else {
                    break;
                };
                gone.extend(all.remove(longest));
            }
        }
        gone.into_iter().for_each(Waker::wake);
        let place = self.clone();
        Bytes::from_owner(Held { bytes, place })
    }

    /// It waits for the other side from now on, if it did not before. The answer is whether it may.
    fn stands(&self, waker: &Waker) -> bool {
        let all = &mut *self.all();
        let Some(one) = all.ones.get_mut(&self.id) else {
            return false;
        };
        let now = Instant::now();
        let (since, told) = one.still.get_or_insert_with(|| (now, waker.clone()));
        told.clone_from(waker);
        all.still.insert((*since, self.id));
        true
    }

    fn gets_on(&self) {
        let all = &mut *self.all();
        let still = all.ones.get_mut(&self.id).and_then(|one| one.still.take());
        if let Some((since, _)) = still {
            all.still.remove(&(since, self.id));
        }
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

fn let_go() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "stood still for too long")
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
            if self.place.stands(cx.waker()) {
                return Poll::Pending;
            }
            return Poll::Ready(Some(Err(axum::Error::new(let_go()))));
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

/// A connection that ends when it is let go while it cannot send.
struct Connection<Io> {
    io: Io,
    place: Place,
    stands: bool,
}

impl<Io> Connection<Io> {
    fn watch<T>(&mut self, cx: &Context<'_>, sent: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if sent.is_pending() {
            self.stands = true;
            return match self.place.stands(cx.waker()) {
                true => Poll::Pending,
                false => Poll::Ready(Err(let_go())),
            };
        }
        if std::mem::take(&mut self.stands) {
            self.place.gets_on();
        }
        sent
    }
}

impl<Io> Drop for Connection<Io> {
    fn drop(&mut self) {
        let _ = self.place.all().remove(self.place.id);
    }
}

impl<Io: AsyncRead + Unpin> AsyncRead for Connection<Io> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        to: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, to)
    }
}

impl<Io: AsyncWrite + Unpin> AsyncWrite for Connection<Io> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let sent = Pin::new(&mut self.io).poll_write(cx, bytes);
        self.watch(cx, sent)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        parts: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let sent = Pin::new(&mut self.io).poll_write_vectored(cx, parts);
        self.watch(cx, sent)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

struct Connections<L> {
    from: L,
    most: usize,
    all: Arc<Mutex<All>>,
}

impl<L: Listener> Listener for Connections<L> {
    type Io = Connection<L::Io>;
    type Addr = L::Addr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (io, from) = self.from.accept().await;
        let mut place = Place {
            id: 0,
            most: self.most,
            all: self.all.clone(),
        };
        place.id = {
            let all = &mut *place.all();
            all.last += 1;
            all.ones.insert(all.last, One::default());
            all.last
        };
        let stands = false;
        (Connection { io, place, stands }, from)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.from.local_addr()
    }
}

impl<L: Listener> Connected<IncomingStream<'_, Connections<L>>> for Place {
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
    L: Listener,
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
