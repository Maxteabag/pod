use std::process::ExitCode;

use clarp_host::config::{Config, USAGE};

pub(crate) fn run() -> ExitCode {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|verb| verb == "pre-upgrade-backup") {
        args.next();
        return match clarp_host::admin_ops::pre_upgrade_backup_cli(&args.collect::<Vec<_>>()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("clarp-host pre-upgrade-backup: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.peek().is_some_and(|verb| verb == "e2e") {
        args.next();
        return match clarp_host::privacy_e2e::command(&args.collect::<Vec<_>>()) {
            Ok(output) => {
                if let Some(public_key) = output {
                    println!("{public_key}");
                }
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("clarp-host e2e: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.peek().map(String::as_str) == Some("pair") {
        args.next();
        let token = std::env::var("CLARP_HOST_TOKEN").unwrap_or_default();
        return match clarp_host::admin::pair(args, &token) {
            Ok(shown) => {
                println!("{shown}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!(
                    "clarp-host pair: {error}\n{}",
                    clarp_host::admin::PAIR_USAGE
                );
                ExitCode::from(2)
            }
        };
    }
    if args.peek().map(String::as_str) == Some("network") {
        args.next();
        let token = std::env::var("CLARP_HOST_TOKEN").unwrap_or_default();
        return match clarp_host::admin::network(args, &token) {
            Ok(shown) => {
                println!("{shown}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!(
                    "clarp-host network: {error}\n{}",
                    clarp_host::admin::NETWORK_USAGE
                );
                ExitCode::from(2)
            }
        };
    }
    if matches!(args.peek().map(String::as_str), Some("peer" | "peers")) {
        let json_output = args.next().as_deref() == Some("peers");
        let token = std::env::var("CLARP_HOST_TOKEN").unwrap_or_default();
        let peer_token = std::env::var("CLARP_PEER_TOKEN").unwrap_or_default();
        return match clarp_host::admin::peer(args, &token, &peer_token, json_output) {
            Ok(shown) => {
                println!("{shown}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!(
                    "clarp-host peer: {error}\n{}",
                    clarp_host::admin::PEER_USAGE
                );
                ExitCode::from(2)
            }
        };
    }
    if args.peek().map(String::as_str) == Some("tool-token") {
        // The token of the agents' tools, from the administrator's in CLARP_HOST_TOKEN: what
        // install-host writes into the tools' own file, so that no script needs the other.
        args.next();
        let token = std::env::var("CLARP_HOST_TOKEN").unwrap_or_default();
        if token.is_empty() || args.next().is_some() {
            eprintln!("usage: CLARP_HOST_TOKEN=... clarp-host tool-token");
            return ExitCode::from(2);
        }
        println!("{}", clarp_host::tool_token(&token));
        return ExitCode::SUCCESS;
    }
    if args.peek().map(String::as_str) == Some("tool") {
        args.next();
        // What the turn was given for its agent's tools; the administrator's, when the
        // administrator calls a tool by hand. The administrator's token put in CLARP_HOST_TOKEN
        // on purpose is the owner's mode, and is said so (`OWNER_MODE_HEADER`); the one a
        // tool finds in the installer's file is not.
        let env_nonempty = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let tools =
            env_nonempty("POD_TOOL_TOKEN").or_else(|| env_nonempty(clarp_host::TOOL_TOKEN_ENV));
        let owners = env_nonempty("POD_HOST_TOKEN").or_else(|| env_nonempty("CLARP_HOST_TOKEN"));
        let owner_mode = tools.is_none() && owners.is_some();
        let token = tools.or(owners).unwrap_or_default();
        let outcome = clarp_host::admin::tool(args, &token, owner_mode);
        print!("{}", outcome.stdout);
        eprint!("{}", outcome.stderr);
        return ExitCode::from(outcome.exit);
    }
    if args.peek().map(String::as_str) == Some("import") {
        args.next();
        let source = std::env::var("CLARP_SOURCE_TOKEN").unwrap_or_default();
        let token = std::env::var("CLARP_HOST_TOKEN").unwrap_or_default();
        let files = std::env::var("CLARP_FILES_TOKEN").unwrap_or_default();
        return match clarp_host::admin::import(args, &source, &token, &files) {
            Ok(shown) => {
                println!("{shown}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!(
                    "clarp-host import: {error}\n{}",
                    clarp_host::admin::IMPORT_USAGE
                );
                ExitCode::from(2)
            }
        };
    }
    let config = match Config::from_args(args) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("clarp-host: {error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    clarp_host::crash_hook::install(config.data_dir.clone());
    if let Err(why) = clarp_host::config::name_config_dir(config.config_dir.clone()) {
        eprintln!("clarp-host: {why}");
        return ExitCode::from(2);
    }
    clarp_host::set_lane_limits_default(config.lane_limits_default.as_deref());
    let worker_threads = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .clamp(4, 8);
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("clarp-host: the runtime could not be started: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(crate::serve(config));
    // After the HTTP drain, dropping the runtime must not start another wait
    // for blocking requests. The turns live in their own units.
    runtime.shutdown_background();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("clarp-host: {error}");
            ExitCode::FAILURE
        }
    }
}
