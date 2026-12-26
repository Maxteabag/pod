use pod_bridge_mcp::{run_stdio, BridgeClient, BRIDGE_VERSION};
use std::process::ExitCode;
use tokio::io::BufReader;

#[tokio::main]
async fn main() -> ExitCode {
    let mut org_url = std::env::var("POD_ORG_URL").unwrap_or_default();
    let mut token = std::env::var("POD_ORG_TOKEN").unwrap_or_default();

    let mut allow_insecure_http = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("pod-bridge-mcp {BRIDGE_VERSION}");
                return ExitCode::SUCCESS;
            }
            "--org-url" | "--url" => {
                if let Some(val) = args.next() {
                    org_url = val;
                }
            }
            "--token" => {
                if let Some(val) = args.next() {
                    token = val;
                }
            }
            "--allow-insecure-http" => allow_insecure_http = true,
            "--help" | "-h" => {
                eprintln!(
                    "usage: pod-bridge-mcp [--org-url URL] [--token TOKEN] \
                     [--allow-insecure-http] [--version]\n\
                     Environment: POD_ORG_URL, POD_ORG_TOKEN\n\
                     URL is https://, or http:// on this machine. --allow-insecure-http sends the\n\
                     token unencrypted to another machine: only for a network you trust."
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("pod-bridge-mcp: unknown argument: {other}");
                return ExitCode::FAILURE;
            }
        }
    }

    if org_url.trim().is_empty() {
        eprintln!("pod-bridge-mcp: POD_ORG_URL (or --org-url) is required");
        return ExitCode::FAILURE;
    }

    let client = if allow_insecure_http {
        BridgeClient::over_cleartext(org_url, token)
    } else {
        BridgeClient::new(org_url, token)
    };
    let client = match client {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pod-bridge-mcp: {e}");
            return ExitCode::FAILURE;
        }
    };

    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    if let Err(e) = run_stdio(stdin, stdout, &client).await {
        eprintln!("pod-bridge-mcp: stdio error: {e}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
