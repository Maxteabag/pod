//! Host-local shell hooks. They receive JSON as data, never interpolated shell text.
use super::*;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn failed(message: &str) -> ApiError {
    refused(StatusCode::BAD_GATEWAY, message)
}

#[cfg(unix)]
struct Group(Option<u32>);
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            // The shell may have left descendants holding its output pipe.
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

async fn run(
    app: &App,
    artifact: &Artifact,
    command: &str,
    action: Option<(&str, &Value)>,
) -> Result<String, ApiError> {
    let data = artifact
        .payload
        .get("data")
        .ok_or_else(|| invalid("missing native UI data"))?;
    let input = data.to_string();
    let mut cmd = crate::child::asynchronous("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(&app.config.data_dir)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("CLARP_DATA_DIR", &app.config.data_dir)
        .env("POD_ARTIFACT_ID", &artifact.artifact_id)
        .env("POD_ARTIFACT_SESSION", &artifact.session);
    if let Some((name, payload)) = action {
        let args = payload.to_string();
        if args.len() > 65536 || name.len() > 1024 || name.contains('\0') {
            return Err(invalid("invalid action or payload size"));
        }
        cmd.env("CLARP_ACTION", name).env("CLARP_PAYLOAD", args);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|_| failed("could not launch native UI hook"))?;
    #[cfg(unix)]
    let _group = Group(child.id());
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| failed("missing hook input"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| failed("missing hook output"))?
        .take((ui::MAX_INSTANCE_BYTES + 1) as u64);
    let mut output = Vec::new();
    let feed = async move {
        match stdin.write_all(input.as_bytes()).await {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            result => result,
        }
    };
    let read = async {
        stdout.read_to_end(&mut output).await?;
        if output.len() > ui::MAX_INSTANCE_BYTES {
            return Err(std::io::Error::other("hook output too large"));
        }
        Ok(())
    };
    let work = async { tokio::try_join!(feed, read, child.wait()) };
    let (_, _, status) = tokio::time::timeout(
        Duration::from_secs(clarp_dashboards::COMMAND_TIMEOUT_SECS),
        work,
    )
    .await
    .map_err(|_| failed("native UI hook timed out"))?
    .map_err(|_| failed("native UI hook output failed or exceeded its limit"))?;
    if !status.success() {
        return Err(failed("native UI hook failed"));
    }
    String::from_utf8(output).map_err(|_| failed("native UI hook did not return UTF-8"))
}

pub(super) async fn refresh(
    app: &App,
    member: &Member,
    artifact: &Artifact,
) -> Result<Value, ApiError> {
    let def = ui::definition(&artifact.payload).map_err(invalid)?;
    let Some(command) = def.command else {
        return Ok(json!({"artifact":find(app,&artifact.artifact_id),"changed":false}));
    };
    let out = run(app, artifact, &command, None).await?;
    let value: Value = serde_json::from_str(&out)
        .map_err(|_| failed("generator must return a JSON data object"))?;
    if !value.is_object() {
        return Err(failed("generator must return a JSON data object"));
    }
    if artifact.payload.get("data") == Some(&value) {
        return Ok(json!({"artifact":find(app,&artifact.artifact_id),"changed":false}));
    }
    let expected = artifact.payload.get("revision").cloned();
    let patch = Fields::from_iter([
        ("expected_revision".to_owned(), json!(expected)),
        ("data".to_owned(), value),
    ]);
    // Live data is no version of the layout, and nobody wrote it.
    let by = history::Author::Unknown;
    update(app, member, &artifact.artifact_id, patch, false, by).await
}

pub(super) async fn action(
    app: &App,
    member: &Member,
    artifact: &Artifact,
    fields: &Fields,
) -> Result<Value, ApiError> {
    let name = fields
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("action required"))?;
    let empty = json!({});
    let args = fields
        .get("payload")
        .filter(|p| !p.is_null())
        .unwrap_or(&empty);
    if fields
        .get("expected_revision")
        .is_some_and(|v| Some(v) != artifact.payload.get("revision"))
    {
        return Err(refused(StatusCode::CONFLICT, "native UI revision conflict"));
    }
    if !ui::offers_action(&artifact.payload, name, args) {
        return Err(refused(
            StatusCode::CONFLICT,
            "action not offered by current layout",
        ));
    }
    let def = ui::definition(&artifact.payload).map_err(invalid)?;
    let action = def
        .action_command
        .ok_or_else(|| refused(StatusCode::CONFLICT, "no local action hook installed"))?;
    let revision = artifact
        .payload
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("missing revision"))?;
    ask_agent(
        member,
        Want::CheckNativeAction {
            artifact_id: artifact.artifact_id.clone(),
            revision,
        },
    )
    .await?;
    let result = run(app, artifact, &action, Some((name, args))).await?;
    Ok(json!({"ok":true,"message":result.trim(),"action":name,"refresh":def.command.is_some()}))
}
