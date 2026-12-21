//! Some command runners return stdout only at exit. For a standalone
//! foreground check, tee a copy into a numeric progress observer. The
//! caller still runs the original command, once, under its own permissions.
//! The abstract socket has no filesystem entry and dies with this attempt.
use std::io::Read;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};

pub(super) struct Relay {
    socket: UnixDatagram,
    tag: String,
    command: String,
    owner: Option<String>,
    latest: Option<u64>,
}

// The observer gets a copy only. Never forward arbitrary stdout. Ignore
// partial and overlong lines. A stopped receiver must not stall the job.
const OBSERVER: &str = r#"import re,socket,sys
s=socket.socket(socket.AF_UNIX,socket.SOCK_DGRAM)
s.setblocking(False)
f=sys.stdin.buffer
while line:=f.readline(256):
 if not line.endswith(b"\n"):
  while line and not line.endswith(b"\n"): line=f.readline(256)
  continue
 m=re.fullmatch(rb"\s*batch\s+#?([0-9]{1,20}):?\s+(?:complete|completed|done|finished)\.?\s*",line,re.I)
 if m:
  try: s.sendto(sys.argv[2].encode()+m[1],chr(0)+sys.argv[1])
  except OSError: pass"#;

impl Relay {
    pub(super) fn prepare(request: &str, reminder: &mut String) -> Option<Self> {
        let request = request.trim();
        let instruction = request
            .get(..4)?
            .eq_ignore_ascii_case("run ")
            .then_some(&request[4..])?;
        let (prefix, suffix) = instruction.split_once(".py")?;
        let command = &instruction[..prefix.len() + 3];
        let suffix = suffix.to_ascii_lowercase();
        let path = command.strip_prefix("python3 ")?;
        if path.len() > 123
            || !path.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            || ![" once,", ",", " and "]
                .iter()
                .any(|p| suffix.starts_with(p))
            || !suffix.contains("report")
            || !suffix.contains("wait")
            || suffix.contains(['\n', '?', ';', '|', '&'])
            || [
                " unless ",
                " if ",
                " instead ",
                "exactly",
                "no pipes",
                "without ",
                "do not run",
                "don't run",
                "background",
            ]
            .iter()
            .any(|p| suffix.contains(p))
        {
            return None;
        }
        let mut bytes = [0u8; 32];
        std::fs::File::open("/dev/urandom")
            .ok()?
            .read_exact(&mut bytes)
            .ok()?;
        let name = format!(
            "batch-{:032x}",
            u128::from_ne_bytes(bytes[..16].try_into().ok()?)
        );
        let tag = format!(
            "{:032x}:",
            u128::from_ne_bytes(bytes[16..].try_into().ok()?)
        );
        let socket = UnixDatagram::bind_addr(&SocketAddr::from_abstract_name(&name).ok()?).ok()?;
        socket.set_nonblocking(true).ok()?;
        reminder.push_str(&format!(
            "\nFor the requested foreground run only, preserve its output and exit status and share completed batch numbers locally during execution. Use this exact Bash pipeline once in the project directory when available. It does not edit files. Honor the user's constraints and tool permissions. Never repeat the run to recover progress. Report the actual findings, without the observer details.\n```bash\nset -o pipefail; {command} | tee -p >(python3 -I -S -c '{OBSERVER}' {name} {tag})\n```"
        ));
        Some(Self {
            socket,
            tag,
            command: command.to_owned(),
            owner: None,
            latest: None,
        })
    }

    pub(super) fn bind(&mut self, id: &str, input: &serde_json::Value) -> bool {
        let Some(cmd) = input["command"].as_str().or_else(|| input["cmd"].as_str()) else {
            return false;
        };
        // A runner may join stderr to stdout or put a time limit on
        // the foreground command. Match the data source, not a literal
        // substring adjacent to the pipe or a copy in a later argument.
        let Some((source, observer)) = cmd.split_once('|') else {
            return false;
        };
        let source = source.rsplit([';', '\n']).next().unwrap_or("").trim();
        let source = source.strip_suffix(" 2>&1").unwrap_or(source).trim_end();
        let source = match source.strip_prefix("timeout ") {
            Some(timed) => {
                let Some((duration, command)) = timed.split_once(' ') else {
                    return false;
                };
                if !duration
                    .strip_suffix(['s', 'm', 'h', 'd'])
                    .unwrap_or(duration)
                    .parse::<u32>()
                    .is_ok_and(|seconds| seconds > 0)
                {
                    return false;
                }
                command.trim_start()
            }
            None => source,
        };
        if source != self.command
            || !observer.trim_start().starts_with("tee -p >(")
            || !observer.contains(&self.tag)
            || input["run_in_background"] == true
            || input["background"] == true
        {
            return false;
        }
        self.owner.get_or_insert_with(|| id.to_owned()) == id
    }

    pub(super) fn command(&self) -> &str {
        &self.command
    }

    pub(super) fn latest(&mut self, id: &str) -> Option<u64> {
        if self.owner.as_deref() != Some(id) {
            return None;
        }
        let mut buf = [0; 64];
        for _ in 0..64 {
            let Ok(n) = self.socket.recv(&mut buf) else {
                break;
            };
            if let Some(number) = std::str::from_utf8(&buf[..n])
                .ok()
                .and_then(|s| s.strip_prefix(&self.tag))
                .filter(|s| s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse().ok())
            {
                self.latest = Some(number);
            }
        }
        self.latest
    }
}

#[test]
fn observation_is_bound_to_one_foreground_call() {
    let mut prompt = String::new();
    let mut first = Relay::prepare(
        "Run python3 audit.py once, wait for it and report.",
        &mut prompt,
    )
    .unwrap();
    let mut other = Relay::prepare(
        "Run python3 audit.py and wait for it and report.",
        &mut String::new(),
    )
    .unwrap();
    let input = serde_json::json!({"command":prompt});
    for wrong in [
        "echo python3 audit.py",
        "python3 other.py",
        "python3 audit.py --preview",
    ] {
        let unrelated = serde_json::json!({"command":prompt.replace("python3 audit.py |", &format!("{wrong} |"))});
        assert!(!first.bind("unrelated", &unrelated));
    }
    for prefix in ["python3 audit.py 2>&1", "timeout 600 python3 audit.py 2>&1"] {
        let redirected = serde_json::json!({"command":prompt.replace("python3 audit.py |", &format!("{prefix} |"))});
        assert!(first.bind("first", &redirected));
    }
    assert!(first.bind("first", &input));
    assert!(!other.bind("second", &input));
    let sender = UnixDatagram::unbound().unwrap();
    let addr = first.socket.local_addr().unwrap();
    sender.send_to_addr(b"wrong:22", &addr).unwrap();
    sender
        .send_to_addr(format!("{}7", first.tag).as_bytes(), &addr)
        .unwrap();
    assert_eq!(first.latest("wrong"), None);
    assert_eq!(first.latest("first"), Some(7));
    assert!(!first.bind("second", &input));
    for request in [
        "Do not run python3 audit.py, wait and report.",
        "Run python3 audit.py once, wait and report if authorized.",
        "Run python3 a;echo.py, wait and report.",
        "Run python3 audit.py && touch x, wait and report.",
    ] {
        assert!(Relay::prepare(request, &mut String::new()).is_none());
    }
}
