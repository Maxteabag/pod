use super::{limit, serve};
use axum::body::Bytes;
use axum::extract::Path;
use axum::routing::{get, post};
use axum::Router;
use socket2::{Domain, Socket, Type};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{mpsc, Arc, Barrier};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;
const SOON: Duration = Duration::from_millis(200);
const AT_LAST: Duration = Duration::from_secs(30);

/// A server with one thread, which does nothing while it is `busy`. One of its answers is `later`.
fn start(most: usize, busy: &Arc<Barrier>, later: &Arc<Notify>) -> SocketAddr {
    let (busy, later) = (busy.clone(), later.clone());
    let wait = || async move {
        busy.wait();
        busy.wait();
    };
    let answer_later = || async move {
        later.notified().await;
        vec![0; 16 * MIB]
    };
    let app = Router::new()
        .route(
            "/now/{kib}",
            get(|Path(kib): Path<usize>| async move { vec![0; kib * KIB] }),
        )
        .route("/later", get(answer_later))
        .route("/echo", post(|body: Bytes| async { body }))
        .route("/busy", get(wait));
    let (say, hear) = mpsc::channel();
    std::thread::spawn(move || {
        let mut one_thread = tokio::runtime::Builder::new_current_thread();
        one_thread.enable_all().build().unwrap().block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            say.send(listener.local_addr().unwrap()).unwrap();
            serve(listener, app, most, std::future::pending()).await
        })
    });
    hear.recv().unwrap()
}

fn ask(server: SocketAddr, what: &str, more: &str) -> TcpStream {
    say(TcpStream::connect(server).unwrap(), what, more)
}

/// Asks for an answer of which hardly anything arrives before it is taken.
fn ask_slowly(server: SocketAddr, what: &str, more: &str) -> TcpStream {
    let socket = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
    socket.set_recv_buffer_size(4 * KIB).unwrap();
    socket.connect(&server.into()).unwrap();
    say(socket.into(), what, more)
}

fn say(mut stream: TcpStream, what: &str, more: &str) -> TcpStream {
    let head = format!("{what} HTTP/1.1\r\nHost: x\r\n{more}\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream
}

/// What comes until the end, or until nothing has come for so long.
fn read_on(stream: &mut TcpStream, patience: Duration) -> Vec<u8> {
    stream.set_read_timeout(Some(patience)).unwrap();
    let mut taken = Vec::new();
    let _ = stream.read_to_end(&mut taken);
    taken
}

#[test]
fn whoever_gets_on_while_the_server_is_busy_is_kept() {
    let (busy, later) = (Arc::new(Barrier::new(2)), Arc::new(Notify::new()));
    // That is enough for two of the answers, and not for three.
    let server = start(42 * MIB, &busy, &later);

    let mut comes = ask(server, "GET /later", "Connection: close\r\n");
    // One takes an answer, one sends a request, and the last of the three will do nothing.
    let mut reads = ask(server, "GET /now/16384", "Connection: close\r\n");
    reads.read_exact(&mut [0]).unwrap();
    let length = "Connection: close\r\nContent-Length: 6\r\n";
    let mut sends = ask(server, "POST /echo", length);
    sends.write_all(b"abc").unwrap();
    let mut stands = ask(server, "GET /now/16384", "Connection: close\r\n");
    stands.read_exact(&mut [0]).unwrap();

    let _asked = ask(server, "GET /busy", "");
    busy.wait();
    let mut taken = read_on(&mut reads, SOON);
    sends.write_all(b"def").unwrap();
    // This is too much. The server has not seen yet that two of the three have got on.
    later.notify_one();
    busy.wait();

    taken.extend(read_on(&mut reads, AT_LAST));
    assert!(taken.len() > 16 * MIB, "{} bytes", taken.len());
    let answer = read_on(&mut sends, AT_LAST);
    let answer = String::from_utf8_lossy(&answer);
    assert!(answer.ends_with("\r\n\r\nabcdef"), "{answer}");
    assert!(read_on(&mut comes, AT_LAST).len() > 16 * MIB);
    assert!(read_on(&mut stands, AT_LAST).len() < 16 * MIB);
}

/// Others come meanwhile, one after the other, and take nothing.
#[test]
fn whoever_takes_a_little_at_a_time_is_kept() {
    // Beside what is for the first one, that is enough for a few of the others.
    let server = start(24 * MIB, &Arc::new(Barrier::new(2)), &Arc::default());
    let mut slow = ask_slowly(server, "GET /now/8192", "Connection: close\r\n");
    let mut taken = vec![0; 100 * 64 * KIB];
    let mut others = Vec::new();
    for piece in taken.chunks_mut(64 * KIB) {
        slow.read_exact(piece).unwrap();
        let mut one = ask(server, "GET /now/1024", "");
        one.read_exact(&mut [0]).unwrap();
        others.push(one);
    }
    taken.extend(read_on(&mut slow, AT_LAST));
    assert!(taken.len() > 8 * MIB, "{} bytes", taken.len());
    assert!(read_on(&mut others[0], SOON).len() < MIB);
}

#[test]
fn a_limit_counts_whether_a_container_has_it_or_a_service() {
    let read = |path: &std::path::Path| {
        let limit = match path.to_str()? {
            "/sys/fs/cgroup/memory.max" => "4096\n",
            "/sys/fs/cgroup/system.slice/memory.max" => "max\n",
            "/sys/fs/cgroup/system.slice/pod-org.service/memory.max" => "1024\n",
            "/sys/fs/cgroup/small.slice/memory.max" => "512\n",
            _ => return None,
        };
        Some(limit.to_string())
    };
    for (own, least) in [
        ("0::/\n", 4096),
        ("0::/system.slice/pod-org.service\n", 1024),
        ("0::/small.slice/pod-org.service\n", 512),
        // In some containers it says where that is on the machine, which is not to be seen there.
        ("0::/system.slice/docker-1.scope\n", 4096),
    ] {
        assert_eq!(limit(own, read), Some(least), "{own}");
    }
    assert_eq!(limit("0::/\n", |_| None), None);
}

/// What the kernel has of this server's answers, whether their connections are open or not.
#[cfg(target_os = "linux")]
fn in_kernel(server: SocketAddr) -> usize {
    let of_server = format!(":{:04X}", server.port());
    let all = std::fs::read_to_string("/proc/net/tcp").unwrap();
    let lines = all.lines().map(|line| line.split_whitespace().collect());
    let ours = lines.filter(|line: &Vec<&str>| line[1].ends_with(&of_server));
    let sent = ours.map(|line| usize::from_str_radix(&line[4][..8], 16).unwrap());
    sent.sum()
}

/// These answers are so short that the server is done with them at once. The kernel has them then.
#[cfg(target_os = "linux")]
#[test]
fn what_only_the_kernel_has_is_counted() {
    const MOST: usize = MIB;
    const ANSWER: usize = 48 * KIB;
    for more in ["Connection: close\r\n", ""] {
        let server = start(MOST, &Arc::new(Barrier::new(2)), &Arc::default());
        let all = (0..40).map(|_| {
            let mut one = ask_slowly(server, "GET /now/48", more);
            one.read_exact(&mut [0]).unwrap();
            one
        });
        let mut all: Vec<_> = all.collect();
        let (begun, mut taken) = (Instant::now(), usize::MAX);
        while taken > MOST && begun.elapsed() < AT_LAST {
            std::thread::sleep(Duration::from_millis(20));
            taken = in_kernel(server);
        }
        assert!(taken <= MOST, "{} KiB, {more:?}", taken / 1024);
        assert!(read_on(&mut all[39], SOON).len() > ANSWER, "{more:?}");
        assert!(read_on(&mut all[0], SOON).len() < ANSWER, "{more:?}");
    }
}
