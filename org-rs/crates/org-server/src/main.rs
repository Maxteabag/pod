mod cli;

use axum::serve::ListenerExt;
use org_core::{ApiError, AppState};
use org_server::policy::leave_to_members;
use org_server::{standing, try_build_app};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::Notify;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_usage() {
    eprintln!(
        "Usage:\n  pod-org-host --version\n  pod-org-host skill-draft --help\n  pod-org-host front-desk --help\n  pod-org-host doctor calls [--data <DIR>]\n  pod-org-host serve --data <DIR> --listen <HOST:PORT> [--org-name <NAME>] [--bootstrap-token <TOKEN>]\n\nserve reads POD_ORG_DATA, POD_ORG_LISTEN, POD_ORG_NAME and POD_ORG_BOOTSTRAP_TOKEN for flags left out. POD_ORG_PUBLIC_URL is the https address at which members find it. POD_ORG_PERSONAL=true says that a person runs it for themselves, and not a company for its people."
    );
}

/// A container is configured through its environment. A flag that was given wins.
fn from_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Whether a person runs the organization for themselves. Nothing in it says so by itself.
fn personal() -> Result<bool, ApiError> {
    match from_env("POD_ORG_PERSONAL").as_deref().map(str::trim) {
        Some("true" | "1") => Ok(true),
        None | Some("false" | "0") => Ok(false),
        Some(_) => Err(ApiError::internal("POD_ORG_PERSONAL is 'true' or 'false'")),
    }
}

/// What a stop leaves the requests under way. A room's event stream stays open for as long as
/// somebody reads it, so waiting for every connection to end would be waiting for ever; whoever
/// asked for the stop kills after ten seconds or more.
const DRAIN: Duration = Duration::from_secs(5);

/// Whoever takes nothing of what they are sent for so long is not there any more, whatever their
/// system still answers. Until then the server keeps a part of it for them.
#[cfg(target_os = "linux")]
const STANDS_STILL_MS: u32 = 5 * 60 * 1000;

/// Ctrl-C in a terminal, SIGTERM from a service manager or a container runtime. As the first
/// process of a container this one does not get the usual action of a signal it does not handle.
async fn stop_requested() {
    let interrupted = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let terminated = async {
        match signal(SignalKind::terminate()) {
            Ok(mut asked) => {
                asked.recv().await;
            }
            Err(err) => {
                eprintln!("cannot listen for SIGTERM: {err}");
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::select! {
        () = interrupted => {}
        () = terminated => {}
    }
}

/// Says as JSON whether what the environment sets up works, and which part of it does not.
async fn doctor(args: &[String]) -> ExitCode {
    let data = match args {
        [what] if what == "calls" => from_env("POD_ORG_DATA").map(PathBuf::from),
        [what, flag, dir] if what == "calls" && flag == "--data" => Some(PathBuf::from(dir)),
        _ => {
            print_usage();
            return ExitCode::from(2);
        }
    };
    let found = org_calls::examine(from_env, data.as_deref()).await;
    println!("{found:#}");
    if found["ok"] == true {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return ExitCode::from(2);
    }

    if cli::handles(&args) {
        return cli::run(&args).await;
    }

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("pod-org-host {VERSION}");
        return ExitCode::SUCCESS;
    }

    if args[0] == "doctor" {
        return doctor(&args[1..]).await;
    }

    if args[0] != "serve" {
        eprintln!("unknown subcommand: {}", args[0]);
        print_usage();
        return ExitCode::from(2);
    }

    let mut data_dir: Option<PathBuf> = None;
    let mut listen_addr: Option<String> = None;
    let mut org_name: Option<String> = None;
    let mut bootstrap_token: Option<String> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--data" => {
                i += 1;
                data_dir = args.get(i).map(PathBuf::from);
            }
            "--listen" => {
                i += 1;
                listen_addr = args.get(i).cloned();
            }
            "--org-name" => {
                i += 1;
                org_name = args.get(i).cloned();
            }
            "--bootstrap-token" => {
                i += 1;
                bootstrap_token = args.get(i).cloned();
            }
            "--help" | "-h" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown flag: {other}");
                print_usage();
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let Some(data_dir) = data_dir.or_else(|| from_env("POD_ORG_DATA").map(PathBuf::from)) else {
        eprintln!("missing required flag: --data <DIR> (or POD_ORG_DATA)");
        return ExitCode::from(2);
    };
    let listen_addr = listen_addr
        .or_else(|| from_env("POD_ORG_LISTEN"))
        .unwrap_or_else(|| "127.0.0.1:8080".to_string());
    let org_name = org_name.or_else(|| from_env("POD_ORG_NAME"));

    // Opening an unclaimed Org can rotate its bootstrap token. A competing
    // process that cannot serve must not invalidate the live instance's token.
    let listener = match tokio::net::TcpListener::bind(&listen_addr).await {
        Ok(l) => l,
        Err(err) => {
            eprintln!("failed to bind {listen_addr}: {err}");
            return ExitCode::FAILURE;
        }
    };
    // With port 0 the system chose one, and whoever started this has to be told which.
    let listen_addr = listener
        .local_addr()
        .map_or(listen_addr, |bound| bound.to_string());

    // Keep platform-injected credentials out of process arguments and logs.
    // The CLI flag remains available for existing deployments.
    let bootstrap_token = bootstrap_token.or_else(|| from_env("POD_ORG_BOOTSTRAP_TOKEN"));
    let opened = org_calls::configured(from_env).and_then(|calls| {
        let personal = personal()?;
        let opened = AppState::open(&data_dir, org_name.as_deref(), bootstrap_token.as_deref());
        let (mut state, plain_bootstrap) = opened?;
        state.calls = calls.map(Arc::new);
        if personal {
            leave_to_members(&state)?;
        }
        Ok((state, plain_bootstrap))
    });
    let (state, plain_bootstrap) = match opened {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("failed to initialize pod-org-host: {err}");
            return ExitCode::FAILURE;
        }
    };

    if let (None, Some(token)) = (bootstrap_token, plain_bootstrap) {
        println!("BOOTSTRAP_TOKEN={token}");
    }

    println!(
        "pod-org-host listening on {} (org_id={})",
        listen_addr, state.org_id
    );

    let Ok(app) = try_build_app(state.clone()) else {
        eprintln!("failed to initialize managed Host activity");
        return ExitCode::FAILURE;
    };
    // A small SSE delta can follow the response headers before their ACK.
    // Send it immediately, even when the client keeps the connection open.
    let listener = listener.tap_io(|socket| {
        if let Err(error) = socket.set_nodelay(true) {
            eprintln!("could not set TCP_NODELAY: {error}");
        }
        #[cfg(target_os = "linux")]
        if let Err(error) = rustix::net::sockopt::set_tcp_user_timeout(&socket, STANDS_STILL_MS) {
            eprintln!("could not set TCP_USER_TIMEOUT: {error}");
        }
    });
    let stopping = Arc::new(Notify::new());
    let asked = Arc::clone(&stopping);
    let server = standing::serve(listener, app, standing::most(), async move {
        stop_requested().await;
        asked.notify_one();
    });
    let drained = async {
        stopping.notified().await;
        tokio::time::sleep(DRAIN).await;
    };

    let connectors = state.connectors.clone();
    let result = tokio::select! {
        () = connectors.retry_revocations() => return ExitCode::FAILURE,
        result = server => result,
        () = drained => Ok(()),
        () = org_server::push::run(state.clone()) => return ExitCode::FAILURE,
        () = org_calls::run(state.clone()) => return ExitCode::FAILURE,
        () = org_server::media::run(state.clone()) => return ExitCode::FAILURE,
        () = org_server::attention::run(state.clone()) => return ExitCode::FAILURE,
        () = org_server::activity::run(state) => return ExitCode::FAILURE,
    };
    if let Err(err) = result {
        eprintln!("server error: {err}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
