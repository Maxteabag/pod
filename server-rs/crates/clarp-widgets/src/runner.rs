use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{Command, Error, MAX_SPEC_BYTES};

struct ProcessGroup(Option<u32>);

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

pub(crate) async fn run(
    id: &str,
    dir: &Path,
    command: &Command,
    input: Option<Vec<u8>>,
) -> Result<Vec<u8>, Error> {
    let mut cmd = match command {
        Command::Shell(script) => {
            let mut cmd = clarp_child::command("sh");
            cmd.arg("-c").arg(script);
            tokio::process::Command::from(cmd)
        }
        Command::Argv(args) => {
            let (program, args) = args
                .split_first()
                .ok_or(Error::Invalid("empty widget command"))?;
            let mut cmd = clarp_child::command(program);
            cmd.args(args);
            tokio::process::Command::from(cmd)
        }
    };
    let dir = tokio::fs::canonicalize(dir).await?;
    cmd.current_dir(&dir)
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("POD_WIDGET_ID", id)
        .env("POD_WIDGET_DIR", &dir)
        .env("POD_WIDGET_STATE_FILE", dir.join("state.json"))
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|_| Error::Command("could not start widget command"))?;
    let group = ProcessGroup(child.id());
    let stdin = child.stdin.take();
    let mut stdout = child
        .stdout
        .take()
        .ok_or(Error::Command("could not read widget command output"))?
        .take((MAX_SPEC_BYTES + 1) as u64);
    let mut output = Vec::new();
    let feed = async move {
        if let (Some(mut stdin), Some(input)) = (stdin, input) {
            match stdin.write_all(&input).await {
                Ok(()) => {}
                Err(why) if why.kind() == std::io::ErrorKind::BrokenPipe => {}
                Err(_) => return Err(Error::Command("could not write widget action input")),
            }
        }
        Ok(())
    };
    let read = async {
        stdout
            .read_to_end(&mut output)
            .await
            .map_err(|_| Error::Command("could not read widget command output"))?;
        if output.len() > MAX_SPEC_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(())
    };
    let wait = async {
        child
            .wait()
            .await
            .map_err(|_| Error::Command("could not wait for widget command"))
    };
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(feed, read, wait)
    })
    .await;
    // Kill any descendants still holding pipes or running after the command, including on timeout.
    drop(group);
    let (_, _, status) =
        result.map_err(|_| Error::Command("widget command timed out after 15s"))??;
    if !status.success() {
        return Err(Error::Command("widget command failed"));
    }
    Ok(output)
}
