//! Line-oriented PTY. The Host echoes commands. Never synthesize a local prompt or output.
use super::*;
use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::{
    sync::mpsc::{UnboundedSender, unbounded_channel},
    task::JoinHandle,
};

enum Event {
    Online,
    Closed(String),
}
pub(super) struct Shell {
    input: UnboundedSender<Vec<u8>>,
    output: mpsc::Receiver<Event>,
    task: JoinHandle<()>,
    log: Arc<Mutex<Log>>,
}
impl Drop for Shell {
    fn drop(&mut self) {
        self.task.abort();
    }
}
struct Output(Arc<Mutex<Log>>);
impl tokio::io::AsyncWrite for Output {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.0.lock().expect("terminal output").append(bytes);
        Poll::Ready(Ok(bytes.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
pub(super) fn start(app: &App, b: &HubBridge) -> Shell {
    b.set_connected(false);
    b.set_content("".into());
    b.set_command("".into());
    b.set_note(clarp_core::tr!("Connecting…").into());
    let (tx, output) = mpsc::channel();
    let (input, mut keys) = unbounded_channel();
    let engine = app.engine.borrow();
    let connect = engine.server_shell();
    let log = Arc::new(Mutex::new(Log::default()));
    let mut writer = Output(log.clone());
    let task = engine.runtime().spawn(async move {
        let message = match connect.await {
            Ok(pty) => {
                let _ = tx.send(Event::Online);
                let (_, sizes) = clarp_net::terminal::sizes();
                clarp_net::terminal::carry(pty, &mut keys, &mut writer, (100, 32), sizes)
                    .await
                    .line()
                    .to_owned()
            }
            Err(err) => err,
        };
        let _ = tx.send(Event::Closed(message));
    });
    Shell {
        input,
        output,
        task,
        log,
    }
}
impl Shell {
    pub(super) fn poll(&mut self, b: &HubBridge) {
        for event in self.output.try_iter() {
            match event {
                Event::Online => {
                    b.set_connected(true);
                    b.set_note("".into());
                    b.set_problem("".into());
                }
                Event::Closed(why) => {
                    b.set_connected(false);
                    b.set_note("".into());
                    eprintln!("Computer terminal: {why}");
                    b.set_problem(super::trouble("terminal").into());
                }
            }
        }
        if let Ok(mut log) = self.log.try_lock()
            && std::mem::take(&mut log.dirty)
        {
            b.set_content(String::from_utf8_lossy(&log.bytes).as_ref().into());
        }
    }
    pub(super) fn action(&mut self, b: &HubBridge, op: &str) {
        match op {
            "send" if b.get_connected() => {
                let mut keys = b.get_command().as_bytes().to_vec();
                keys.push(b'\r');
                if self.input.send(keys).is_ok() {
                    b.set_command("".into());
                }
            }
            "interrupt" => {
                let _ = self.input.send(vec![3]);
            }
            "copy" => {
                if crate::platform::clipboard::copy(&b.get_content()).is_err() {
                    b.set_note(
                        {
                            // i18n: Computer terminal, pasting failed
                            clarp_core::tr!("The clipboard isn’t available.")
                        }
                        .into(),
                    );
                }
            }
            "clear" => {
                self.log.lock().expect("terminal output").bytes.clear();
                b.set_content("".into());
            }
            _ => {}
        }
    }
}
#[derive(Default)]
struct Log {
    bytes: Vec<u8>,
    dirty: bool,
    escape: u8,
    cr: bool,
}
impl Log {
    fn append(&mut self, chunk: &[u8]) {
        self.dirty = true;
        for &c in chunk {
            self.escape = match (self.escape, c) {
                (0, 27) => 1,
                (1, b'[') => 2,
                (1, b']') => 3,
                (2, 0x40..=0x7e) | (3, 7) | (4, b'\\') => 0,
                (2, _) => 2,
                (3, 27) => 4,
                (3 | 4, _) => 3,
                (0, byte) => {
                    if self.cr && byte != b'\n' {
                        while self.bytes.last().is_some_and(|v| *v != b'\n') {
                            self.bytes.pop();
                        }
                    }
                    self.cr = byte == b'\r';
                    match byte {
                        8 => {
                            if self.bytes.last().is_some_and(|v| *v != b'\n') {
                                while self.bytes.pop().is_some_and(|v| v & 0xc0 == 0x80) {}
                            }
                        }
                        b'\n' | b'\t' | 32..=255 => self.bytes.push(byte),
                        _ => {}
                    }
                    0
                }
                _ => 0,
            };
        }
        if self.bytes.len() > 256 * 1024 {
            let mut cut = self.bytes.len() - 224 * 1024;
            while cut < self.bytes.len() && self.bytes[cut] & 0xc0 == 0x80 {
                cut += 1;
            }
            self.bytes.drain(..cut);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escapes_and_utf8_may_span_frames() {
        let mut log = Log::default();
        for byte in "\x1b]0;title\x07\x1b[31mø\x1b[0m\r\n12%\r100%".bytes() {
            log.append(&[byte]);
        }
        assert_eq!(log.bytes, "ø\n100%".as_bytes());
    }
}
