//! One look at a handed-over browser: the bytes of its VNC server on this machine's loopback,
//! carried over a socket both ways, as they are. The Host reads none of them: they are what the
//! owner sees and types.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::line::{ENDED_WELL, Heard, Heartbeat, Line, Told};

/// What a client asks for by name when it wants the bytes of a screen over a socket.
pub(super) const PROTOCOL: &str = "binary";
/// How much of the screen goes to the client in one message. Small, because what is already on its
/// way to a slow client is what it still sees after the handoff has ended.
const PIECE: usize = 16 * 1024;
/// How long a server on this machine is given to answer.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
/// How long the client is given to take the word that the socket closes.
const CLOSES_WITHIN: Duration = Duration::from_secs(5);
/// A phone that went away is let go, so that it does not hold the browser's screen.
pub(super) const HEARTBEAT: Heartbeat = Heartbeat {
    ping_every: Duration::from_secs(20),
    idle: Duration::from_secs(45),
};

/// Dials the VNC server a browser is shown on.
pub(super) async fn dialled(address: SocketAddr) -> std::io::Result<TcpStream> {
    let screen = tokio::time::timeout(ANSWERS_WITHIN, TcpStream::connect(address))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    // A move of the mouse is a few bytes, and is wanted now.
    screen.set_nodelay(true)?;
    Ok(screen)
}

/// Carries a screen until the client is gone, the VNC server is, or the handoff is over.
pub(super) async fn carried(mut line: Line, screen: TcpStream, mut over: watch::Receiver<()>) {
    let (mut shows, mut takes) = screen.into_split();
    let teller = line.teller();
    let why = {
        let sees = async {
            let mut piece = vec![0u8; PIECE];
            loop {
                match shows.read(&mut piece).await {
                    Ok(0) | Err(_) => return "the browser's screen closed",
                    Ok(count) => {
                        let told = Told::Bytes(piece[..count].to_vec());
                        if teller.send(told).await.is_err() {
                            return "";
                        }
                    }
                }
            }
        };
        let works = async {
            while let Some(heard) = line.heard().await {
                // A screen is spoken to in bytes; a text says nothing to it.
                let Heard::Bytes(bytes) = heard else { continue };
                if takes.write_all(&bytes).await.is_err() {
                    return "the browser's screen closed";
                }
            }
            ""
        };
        tokio::select! {
            biased;
            _ = over.changed() => "this browser handoff is over",
            why = sees => why,
            why = works => why,
        }
    };
    // The browser is let go before the client is told: whatever the client does with the word,
    // nothing it sends reaches the browser any more.
    drop((shows, takes));
    let last = line.tell(Told::Close(ENDED_WELL, why.to_owned()));
    let _ = tokio::time::timeout(CLOSES_WITHIN, last).await;
}
