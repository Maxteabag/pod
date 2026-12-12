//! On Linux a per-turn child initially runs this executable. Do not run the
//! tool, even with an argument or file prompt, until the shim has synced its
//! exact process identity. The child keeps its PID and its own process group
//! across exec. Neither gate nor error channel is inherited by the tool.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitCode, Stdio};

use nix::fcntl::{FcntlArg, FdFlag, fcntl};

pub(super) const MODE: &str = "turn-child";

pub(super) enum Launch {
    Started,
    Refused(io::Error),
}

pub(super) struct Gate {
    response: io::PipeReader,
    inherited: io::PipeWriter,
}

impl Gate {
    /// Called before the shim starts any threads. Only this spawn inherits
    /// the response pipe and the parent closes its copy immediately.
    pub(super) fn new(program: &str, as_file: bool) -> io::Result<(Self, Command)> {
        let (response, inherited) = io::pipe()?;
        let fd = inherited.as_raw_fd();
        fcntl(fd, FcntlArg::F_SETFD(FdFlag::empty()))?;
        let mut command = Command::new("/proc/self/exe");
        command
            .arg(MODE)
            .arg(fd.to_string())
            .arg(if as_file { "file" } else { "pipe" })
            .arg(program);
        Ok((
            Self {
                response,
                inherited,
            },
            command,
        ))
    }

    pub(super) fn release(mut self, child: &mut Child) -> io::Result<Launch> {
        drop(self.inherited);
        let mut ready = [0_u8; 1];
        self.response.read_exact(&mut ready)?;
        if ready != [1] {
            return Err(io::Error::other("invalid launch handshake"));
        }
        let input = child
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("missing launch pipe"))?;
        input.write_all(&[1])?;
        // On successful exec the close-on-exec pipe reaches EOF. On failure
        // the child returns the OS error before it exits.
        let mut result = Vec::new();
        self.response.take(4).read_to_end(&mut result)?;
        if result.is_empty() {
            // A signal during the handoff can close the pipe too. Do not
            // acknowledge a child already known to have been killed. Keep
            // its PID reserved for cleanup and the normal exit observer.
            use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
            let pid = nix::unistd::Pid::from_raw(child.id() as i32);
            let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
            if matches!(waitid(Id::Pid(pid), flags)?, WaitStatus::Signaled(..)) {
                return Err(io::Error::other("the child died during launch"));
            }
            return Ok(Launch::Started);
        }
        let code = result
            .try_into()
            .map_err(|_| io::Error::other("incomplete launch error"))?;
        Ok(Launch::Refused(io::Error::from_raw_os_error(
            i32::from_ne_bytes(code),
        )))
    }
}

pub(super) fn run(mut args: impl Iterator<Item = String>) -> ExitCode {
    let fd = args
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|fd| *fd > 2);
    let (Some(fd), Some(mode), Some(program)) = (fd, args.next(), args.next()) else {
        return ExitCode::from(2);
    };
    if !matches!(mode.as_str(), "file" | "pipe") {
        return ExitCode::from(2);
    }
    // Reopen only the inherited write end of the private pipe. The owned
    // File has close-on-exec set and is closed on every failure path.
    let path = format!("/proc/self/fd/{fd}");
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    if !std::fs::metadata(&path).is_ok_and(|m| m.file_type().is_fifo()) {
        return ExitCode::from(2);
    }
    let Ok(mut status) = std::fs::OpenOptions::new()
        .write(true)
        // If the parent has already died, opening the pipe must not wait
        // for a reader that can never arrive.
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(path)
    else {
        return ExitCode::FAILURE;
    };
    if nix::unistd::close(fd).is_err() || status.write_all(&[1]).is_err() {
        return ExitCode::FAILURE;
    }
    let mut go = [0_u8];
    // This is a one-byte read. No user input can reach the pipe before
    // exec succeeds and the parent has observed the status pipe closing.
    if io::stdin().read_exact(&mut go).is_err() || go != [1] {
        return ExitCode::FAILURE;
    }
    let mut tool = Command::new(program);
    tool.args(args);
    if mode == "file" {
        tool.stdin(Stdio::null());
    }
    let error = tool.exec();
    let _ = status.write_all(&error.raw_os_error().unwrap_or(1).to_ne_bytes());
    ExitCode::FAILURE
}
