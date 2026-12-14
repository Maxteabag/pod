//! A converter can exit while a descendant keeps stdout open. Keep the
//! only reader on this worker so cancellation never has to join a blocked read.
use std::io::{self, Read};
use std::os::windows::io::AsRawHandle;
use std::process::{Child, ChildStdout, ExitStatus};
use std::ptr::null_mut;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::{Foundation::ERROR_BROKEN_PIPE, System::Pipes::PeekNamedPipe};

use super::read_pages;

const POLL: Duration = Duration::from_millis(2);

struct CancellableStdout<'a> {
    pipe: ChildStdout,
    stopped: &'a dyn Fn() -> bool,
}

impl Read for CancellableStdout<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while !(self.stopped)() {
            let mut available = 0;
            // SAFETY: the pipe stays open for the call. Only the byte count
            // is requested, with writable storage and no output buffer.
            let ok = unsafe {
                PeekNamedPipe(
                    self.pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(code) if code == ERROR_BROKEN_PIPE as i32 => Ok(0),
                    _ => Err(error),
                };
            }
            if available != 0 {
                // No other reader can consume these bytes between peek and read.
                let n = buf.len().min(available as usize);
                return self.pipe.read(&mut buf[..n]);
            }
            thread::sleep(POLL);
        }
        // read_to_string would retry an Interrupted error.
        Err(io::ErrorKind::TimedOut.into())
    }
}

fn wait_until(child: &mut Child, stopped: impl Fn() -> bool) -> Option<ExitStatus> {
    while !stopped() {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status);
        }
        thread::sleep(POLL);
    }
    None
}

pub(super) fn collect(
    child: &mut Child,
    count: usize,
    retired: impl Fn() -> bool,
    timeout: Duration,
) -> Option<Vec<String>> {
    let start = Instant::now();
    let stopped = || retired() || start.elapsed() >= timeout;
    let output = CancellableStdout {
        pipe: child.stdout.take().expect("piped stdout"),
        stopped: &stopped,
    };
    if let Some(pages) = read_pages(output, count)
        && let Some(status) = wait_until(child, stopped)
    {
        return status.success().then_some(pages);
    }
    // Termination on Windows is asynchronous. Bound cleanup too, even when
    // the converter is stuck in I/O. Dropping Child closes its process handle.
    if child.kill().is_ok() {
        let killed = Instant::now();
        let _ = wait_until(child, || killed.elapsed() >= Duration::from_millis(100));
    }
    None
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::os::windows::process::CommandExt;
    use std::process::{ChildStdin, Command, Stdio};
    use std::sync::{Arc, mpsc};

    use super::super::EXTRACT_TIMEOUT;
    use super::*;

    #[test]
    fn drains_multiple_pipe_buffers_and_requires_success() {
        let dir = tempfile::tempdir().unwrap();
        let first = "x".repeat(128 * 1024);
        let data = format!("{first}\x0c\x0clast\x0c");
        std::fs::write(dir.path().join("pages.txt"), data).unwrap();
        for code in [0, 1] {
            let mut child = Command::new("cmd.exe")
                .current_dir(dir.path())
                .args(["/d", "/q", "/c"])
                .raw_arg(format!("type pages.txt & exit /b {code}"))
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let pages = collect(&mut child, 3, || false, EXTRACT_TIMEOUT);
            if code == 0 {
                assert_eq!(pages.unwrap(), [first.as_str(), "", "last"]);
            } else {
                assert!(pages.is_none());
            }
        }
    }

    fn silent_writer() -> Command {
        let mut writer = Command::new("cmd.exe");
        writer.args(["/d", "/q", "/e:on", "/c", "set", "/p", "done="]);
        writer
    }

    fn assert_stops(mut child: Child, input: ChildStdin, retire: bool) {
        let ticket = Arc::new(());
        let viewer = Arc::downgrade(&ticket);
        let delay = Duration::from_millis(50);
        thread::scope(|scope| {
            let (finished, receive) = mpsc::sync_channel(1);
            scope.spawn(move || {
                if retire {
                    thread::sleep(delay);
                    drop(ticket);
                }
                // Release the writer even if a blocking read regresses.
                let result = receive.recv_timeout(Duration::from_secs(3));
                drop(input);
                assert_ne!(result, Err(mpsc::RecvTimeoutError::Timeout));
            });
            let timeout = if retire { EXTRACT_TIMEOUT } else { delay };
            let start = Instant::now();
            let pages = collect(&mut child, 1, || viewer.strong_count() == 0, timeout);
            assert!(pages.is_none());
            if retire {
                assert_eq!(viewer.strong_count(), 0);
            } else {
                assert!(start.elapsed() >= timeout);
            }
            let exited = wait_until(&mut child, || start.elapsed() >= Duration::from_secs(2));
            assert!(exited.is_some(), "converter still running after stop");
            finished.send(()).unwrap();
        });
    }

    #[test]
    fn timeout_terminates_a_silent_converter() {
        let mut child = silent_writer()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        assert_stops(child, input, false);
    }

    #[test]
    fn inherited_pdf_stdout_allows_retirement_and_timeout() {
        const WRAPPER: &str = "CLARP_TEST_PDF_STDOUT_WRAPPER";
        if env::var_os(WRAPPER).is_some() {
            // The wrapper exits immediately. Its silent descendant inherits
            // stdout and waits for the test to close the other end of stdin.
            #[expect(
                clippy::zombie_processes,
                reason = "The wrapper must exit before its child"
            )]
            let _writer = silent_writer()
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .spawn()
                .unwrap();
            return;
        }
        for retire in [true, false] {
            let mut wrapper = Command::new(env::current_exe().unwrap())
                .arg("inherited_pdf_stdout_allows_retirement_and_timeout")
                .env(WRAPPER, "1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let input = wrapper.stdin.take().unwrap();
            let start = Instant::now();
            let exit = wait_until(&mut wrapper, || start.elapsed() >= EXTRACT_TIMEOUT);
            assert!(exit.unwrap().success());
            assert_stops(wrapper, input, retire);
        }
    }
}
