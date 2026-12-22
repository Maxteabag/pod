//! Hold a conversation or login lock in the tool itself, preserving its PID and process group.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};

use nix::fcntl::{FcntlArg, FdFlag, fcntl};

pub(crate) struct Lock<'a> {
    shared: bool,
    timeout: Option<Duration>,
    path: &'a str,
    pub(crate) program: &'a str,
    pub(crate) args: &'a [String],
}

// Served-driver detection must see through the same wrappers that we execute.
pub(crate) fn parse(mut words: &[String]) -> Result<Lock<'_>, &'static str> {
    let mut shared = false;
    let mut timeout = None;
    while let Some((word, rest)) = words.split_first() {
        words = rest;
        match word.as_str() {
            "--shared" => shared = true,
            "--exclusive" => shared = false,
            "--no-fork" => {}
            "--nonblock" => timeout = Some(Duration::ZERO),
            "--timeout" => {
                let (seconds, rest) = words.split_first().ok_or("missing timeout")?;
                words = rest;
                timeout = Some(
                    seconds
                        .parse::<f64>()
                        .ok()
                        .and_then(|s| Duration::try_from_secs_f64(s).ok())
                        .ok_or("invalid timeout")?,
                );
            }
            flag if flag.starts_with('-') => return Err("unknown lock option"),
            path => {
                let (program, args) = words.split_first().ok_or("missing program")?;
                return Ok(Lock {
                    shared,
                    timeout,
                    path,
                    program,
                    args,
                });
            }
        }
    }
    Err("missing lock path")
}

impl Lock<'_> {
    fn acquire(&self, file: &File) -> io::Result<()> {
        // File's Unix locking methods use flock(2), just as the lane and login owners do.
        let Some(limit) = self.timeout else {
            return if self.shared {
                file.lock_shared()
            } else {
                file.lock()
            };
        };
        let start = Instant::now();
        loop {
            let result = if self.shared {
                file.try_lock_shared()
            } else {
                file.try_lock()
            };
            match result {
                Ok(()) => return Ok(()),
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) if limit.is_zero() => {
                    return Err(io::Error::from(io::ErrorKind::WouldBlock));
                }
                Err(TryLockError::WouldBlock) => {}
            }
            let remaining = limit.saturating_sub(start.elapsed());
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
            if start.elapsed() >= limit {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
        }
    }

    pub(crate) fn exec(self) -> Result<(), String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path)
            .map_err(|e| format!("{}: {e}", self.path))?;
        self.acquire(&file)
            .map_err(|e| format!("{}: {e}", self.path))?;
        fcntl(file.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::empty()))
            .map_err(|e| format!("cannot inherit {}: {e}", self.path))?;
        // The kernel releases the lock on the last close, including if exec fails and we exit.
        std::mem::forget(file);
        // The Host already assigned this tool its environment and input.
        let error = crate::assigned_tool(self.program, false)
            .args(self.args)
            .exec();
        Err(format!("{}: {error}", self.program))
    }
}
