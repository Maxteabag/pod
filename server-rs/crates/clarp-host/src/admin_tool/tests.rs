use std::path::Path;

use super::messaging::{delayed_sender, parse_delay};
use super::misc::{format_url_answer, paths};
use super::*;

#[test]
fn a_bound_agents_delayed_prompt_goes_out_under_its_name_except_its_own_wakeup_here() {
    let agent = |session: &str, bound: bool| crate::fleet::AgentRecord {
        agent_id: format!("id-{session}"),
        session: session.to_string(),
        backend: "codex".to_string(),
        codex_home: if bound { "/homes/b" } else { "" }.to_string(),
        codex_provider: if bound { "theirs" } else { "" }.to_string(),
        ..crate::fleet::AgentRecord::default()
    };
    let (b, c) = (agent("b", true), agent("c", false));
    let stamped = Some("b".to_string());
    // To another agent: under its name, whatever --from names, here or elsewhere.
    assert_eq!(delayed_sender(Some(&b), Some(&c), None, false), stamped);
    assert_eq!(delayed_sender(Some(&b), Some(&c), Some(&c), false), stamped);
    assert_eq!(delayed_sender(Some(&b), None, None, true), stamped);
    // To itself on this Host: as asked, its --origin kept.
    assert_eq!(delayed_sender(Some(&b), Some(&b), None, false), None);
    // To "itself" on another Host: another Host's agent of that name, so under its name.
    assert_eq!(delayed_sender(Some(&b), Some(&b), None, true), stamped);
    // Sent as itself already, it needs nothing more (another Host refuses it when sent).
    assert_eq!(delayed_sender(Some(&b), Some(&c), Some(&b), true), None);
    // An agent that is not bound, or no turn, is as asked.
    assert_eq!(delayed_sender(Some(&c), Some(&b), None, true), None);
    assert_eq!(delayed_sender(None, Some(&c), None, true), None);
}

#[test]
fn admin_gap_paths_names_the_rust_installation() {
    let answer = paths(Path::new("/fixture/rust-data"));
    assert_eq!(answer.exit, 0);
    let paths: Value = serde_json::from_str(&answer.stdout).unwrap();
    assert_eq!(paths["platform"], std::env::consts::OS);
    assert_eq!(paths["database"], "/fixture/rust-data/fleet.db");
    // A process named no folder (`--config`) shows none.
    assert!(paths["config"].is_null(), "{paths}");
    let service = paths["service"].as_str().unwrap();
    assert!(
        service.ends_with("/systemd/user/clarp-host.service"),
        "{service}"
    );
    assert_eq!(paths["runtime_service"], paths["service"]);
    assert_eq!(paths.get("runtime_socket"), Some(&Value::Null));
    assert_eq!(
        paths["toolchain"],
        format!("{}/tools", paths["share"].as_str().unwrap())
    );
    assert!(paths["cache"].is_string() && paths["logs"].is_string());
}

#[test]
fn admin_gap_help_reports_the_selected_command_without_dispatching() {
    for (args, expected) in [
        ("--help", "usage: pod-admin COMMAND [ARGS...]"),
        ("-h", "usage: pod-admin COMMAND [ARGS...]"),
        (
            "agent --help",
            "usage: pod-admin agent [-h] {archive,archived,branch,",
        ),
        (
            "intention history --help",
            "usage: pod-admin intention history [-h] SESSION",
        ),
        ("agent create -h", "usage: pod-admin agent create [-h]"),
        (
            "prompt --to oak --help",
            "usage: pod-admin prompt [-h] --to TO",
        ),
        ("request --help", "usage: pod-admin request [-h]"),
        ("reply -h", "usage: pod-admin reply [-h]"),
    ] {
        let argv: Vec<_> = args.split_whitespace().map(str::to_string).collect();
        let answer = help(&argv).unwrap();
        assert_eq!(answer.exit, 0);
        assert!(answer.stdout.starts_with(expected), "{}", answer.stdout);
        assert!(answer.stderr.is_empty());
    }
    // The overview says what every command is for, the ones a new user needs first.
    let overview = help(&["--help".to_string()]).unwrap().stdout;
    assert!(overview.contains("  doctor  "), "{overview}");
    assert!(
        overview.contains("check the Host and each agent CLI"),
        "{overview}"
    );
    assert!(help(&["prompt", "--text", "--help"].map(str::to_string)).is_none());
}

#[test]
fn prompt_delay_units_are_preserved() {
    assert_eq!(parse_delay("30s"), Ok(30));
    assert_eq!(parse_delay("2h"), Ok(7_200));
    assert_eq!(parse_delay("1_000s"), Ok(1_000));
    assert!(parse_delay("5d").is_err());
}

#[test]
fn what_this_host_does_not_have_of_clarp_admin_says_so() {
    let legacy = not_here("setup");
    assert_eq!(legacy.exit, NOT_HERE);
    assert!(!legacy.stderr.contains("the Rust Host"));
    assert!(legacy.stderr.contains("pod-admin pair create"));

    let top_help = help(&["--help".to_string()]).unwrap();
    for dead in ["setup", "onboard", "network", "tts", "push", "uninstall"] {
        assert!(
            !top_help.stdout.contains(&format!(",{dead},"))
                && !top_help.stdout.contains(&format!("{{{dead},")),
            "dead stub `{dead}` should not appear in top-level --help: {}",
            top_help.stdout
        );
    }
    let stt_help = help(&["transcription".to_string(), "--help".to_string()]).unwrap();
    assert!(
        stt_help.stdout.contains("{agent,discover,settings}"),
        "{}",
        stt_help.stdout
    );

    let said = usage("the following arguments are required: --to");
    assert_eq!(said.exit, 2);
    assert!(said.stderr.contains("{automation,watcher}"));
    assert!(
        said.stderr
            .ends_with("pod-admin prompt: error: the following arguments are required: --to\n")
    );
}

#[test]
fn admin_url_formats_json_plain_and_loopback_guidance() {
    let loopback_urls = crate::admin_pair::HostUrls {
        primary: "http://127.0.0.1:7690".into(),
        local: "http://127.0.0.1:7690".into(),
        public: None,
        relay: None,
        tailscale: None,
        listen: "127.0.0.1:7690".parse().unwrap(),
        reachable: false,
    };
    let plain = format_url_answer(&loopback_urls, false, false);
    assert_eq!(plain.exit, 0);
    assert!(plain.stdout.starts_with("http://127.0.0.1:7690\n"));
    assert!(plain.stdout.contains("Loopback only"));
    assert!(plain.stdout.contains("tailscale serve --bg 7690"));

    let as_json = format_url_answer(&loopback_urls, false, true);
    assert_eq!(as_json.exit, 0);
    let parsed: Value = serde_json::from_str(&as_json.stdout).unwrap();
    assert_eq!(parsed["url"], "http://127.0.0.1:7690");
    assert_eq!(parsed["reachable"], false);

    let tailscale_urls = crate::admin_pair::HostUrls {
        primary: "https://my-host.example.ts.net".into(),
        local: "http://127.0.0.1:7690".into(),
        public: None,
        relay: None,
        tailscale: Some("https://my-host.example.ts.net".into()),
        listen: "127.0.0.1:7690".parse().unwrap(),
        reachable: true,
    };
    let reachable_plain = format_url_answer(&tailscale_urls, false, false);
    assert_eq!(reachable_plain.stdout, "https://my-host.example.ts.net\n");
}

#[test]
fn command_help_reaches_each_subcommand_and_lists_it_in_its_group() {
    for row in include_str!("../admin_usage.tsv").lines() {
        let Some((name, _)) = row.split_once('\t') else {
            continue;
        };
        let Some((parent, verb)) = name.rsplit_once(' ') else {
            continue;
        };
        let (_, usage) = usage_of(parent).unwrap_or_else(|| panic!("no parent for {name}"));
        assert!(
            usage
                .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
                .any(|s| s == verb),
            "{parent} omits {verb}"
        );
        let mut args: Vec<String> = name.split_whitespace().map(str::to_owned).collect();
        args.push("--help".to_owned());
        assert!(
            help(&args).is_some_and(|reply| reply
                .stdout
                .starts_with(&format!("usage: pod-admin {name}"))),
            "{name}"
        );
    }
}
