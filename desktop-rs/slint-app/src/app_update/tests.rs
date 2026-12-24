use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::tempdir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::install::mac_bundle;
use super::release::{Checker, Package};
use super::stage::{self, Outcome};

const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";
const INCOMPLETE: &str = "3333333333333333333333333333333333333333";

fn name(package: Package, sha: &str) -> String {
    match package {
        Package::Mac => format!("clarp-slint-{sha}-aarch64-macos.zip"),
        Package::Windows => format!("pod-desktop-{sha}-x86_64-windows.zip"),
    }
}

fn asset(name: &str, day: u32) -> Value {
    json!({
        "id": day, "name": name, "state": "uploaded",
        "created_at": format!("2026-12-{day:02}T00:00:00Z"),
    })
}

fn release(assets: &[Value]) -> Vec<u8> {
    serde_json::to_vec(&json!({"assets": assets})).unwrap()
}

struct Reply {
    path: String,
    etag: Option<&'static str>,
    retry_after: Option<u64>,
    conditional: bool,
    status: &'static str,
    body: Vec<u8>,
}

impl Reply {
    fn ok(path: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            path: path.into(),
            etag: None,
            retry_after: None,
            conditional: false,
            status: "200 OK",
            body,
        }
    }
}

fn fixture(replies: Vec<Reply>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let task = thread::spawn(move || {
        for reply in replies {
            let until = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < until =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("no request for {}: {error}", reply.path),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                request.push_str(&line);
            }
            assert!(
                request.starts_with(&format!("GET /{} HTTP/1.1", reply.path)),
                "{request}"
            );
            let lowercase = request.to_ascii_lowercase();
            assert!(lowercase.contains("user-agent: pod-desktop/"), "{request}");
            assert_eq!(
                lowercase.contains("if-none-match: \"desktop-fixture\""),
                reply.conditional,
                "{request}"
            );
            write!(
                stream,
                "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                reply.status,
                reply.body.len()
            )
            .unwrap();
            if let Some(etag) = reply.etag {
                write!(stream, "ETag: {etag}\r\n").unwrap();
            }
            if let Some(delay) = reply.retry_after {
                write!(stream, "Retry-After: {delay}\r\n").unwrap();
            }
            stream.write_all(b"\r\n").unwrap();
            stream.write_all(&reply.body).unwrap();
        }
    });
    (base, task)
}

fn zip(name: &str, content: &[u8]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file(name, options).unwrap();
    zip.write_all(content).unwrap();
    zip.finish().unwrap().into_inner()
}

#[test]
fn selects_newest_complete_asset_for_each_platform() {
    let mut assets = vec![
        asset(&name(Package::Mac, INCOMPLETE), 20),
        asset(&name(Package::Windows, INCOMPLETE), 20),
    ];
    for package in [Package::Mac, Package::Windows] {
        for (sha, day) in [(NEW, 12), (OLD, 11)] {
            let zip = name(package, sha);
            assets.push(asset(&zip, day));
            assets.push(asset(&format!("{zip}.sha256"), day + 1));
        }
    }
    assets.push(asset(
        &format!("pod-desktop-{INCOMPLETE}-x86_64-linux.zip"),
        24,
    ));
    assets.push(asset(
        &format!("clarp-slint-{}-aarch64-macos.zip", "g".repeat(40)),
        25,
    ));
    let body = release(&assets);
    let (base, server) = fixture(vec![
        Reply::ok("release", body.clone()),
        Reply::ok("release", body),
    ]);
    for package in [Package::Mac, Package::Windows] {
        let mut checker = Checker::new(package, OLD, &format!("{base}release"), &base).unwrap();
        let latest = checker.check().unwrap().unwrap();
        assert_eq!(latest.sha, NEW);
        assert_eq!(latest.filename, name(package, NEW));
    }
    server.join().unwrap();
}

#[test]
fn etag_reuses_same_build_and_does_not_downgrade() {
    let current = name(Package::Windows, NEW);
    let older = name(Package::Windows, OLD);
    for complete in [true, false] {
        let mut assets = vec![
            asset(&older, 10),
            asset(&format!("{older}.sha256"), 11),
            asset(&current, 12),
        ];
        if complete {
            assets.push(asset(&format!("{current}.sha256"), 13));
        }
        let (base, server) = fixture(vec![
            Reply {
                etag: Some("\"desktop-fixture\""),
                ..Reply::ok("release", release(&assets))
            },
            Reply {
                conditional: true,
                status: "304 Not Modified",
                ..Reply::ok("release", Vec::new())
            },
        ]);
        let mut checker =
            Checker::new(Package::Windows, NEW, &format!("{base}release"), &base).unwrap();
        assert!(checker.check().unwrap().is_none());
        assert!(checker.check().unwrap().is_none());
        server.join().unwrap();
    }
}

#[test]
fn verifies_sha256() {
    let dir = tempdir().unwrap();
    let archive = dir.path().join("payload.zip");
    fs::write(&archive, b"pod").unwrap();
    let valid = format!("{:x}  payload.zip\n", Sha256::digest(b"pod"));
    assert!(stage::verify(&archive, &valid).is_ok());
    assert!(
        stage::verify(&archive, &"0".repeat(64))
            .unwrap_err()
            .to_string()
            .contains("mismatch")
    );
    assert!(stage::verify(&archive, "bad checksum").is_err());
}

#[test]
fn detects_macos_bundle_and_preserves_the_installed_name() {
    let applications = if cfg!(windows) {
        "C:/Applications"
    } else {
        "/Applications"
    };
    for app in ["Pod.app", "Clarp.app", "My renamed Pod.app"] {
        let root = format!("{applications}/{app}");
        let path = format!("{root}/Contents/MacOS/clarp-slint");
        assert_eq!(mac_bundle(Path::new(&path)), Some(Path::new(&root)));
    }
    for path in [
        format!("{applications}/target/debug/clarp-slint"),
        format!("{applications}/Pod.app/Contents/Resources/clarp-slint"),
        "Pod.app/Contents/MacOS/clarp-slint".to_owned(),
    ] {
        assert!(mac_bundle(Path::new(&path)).is_none());
    }
}

#[test]
fn extracts_only_the_windows_executable_and_rejects_unsafe_paths() {
    let dir = tempdir().unwrap();
    let archive = dir.path().join("package.zip");
    for malicious in [
        "../outside.exe",
        "dir/../outside.exe",
        "/absolute.exe",
        r"dir\..\outside.exe",
        "C:/absolute.exe",
    ] {
        fs::write(&archive, zip(malicious, b"escape")).unwrap();
        let error = stage::extract_windows(&archive, dir.path()).unwrap_err();
        assert!(error.to_string().contains("unsafe"), "{malicious}: {error}");
        assert!(!dir.path().join("pod-desktop.exe").exists());
    }
    fs::write(&archive, zip("pod-desktop.exe", b"executable")).unwrap();
    let path = stage::extract_windows(&archive, dir.path()).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"executable");
}

#[test]
fn stages_verified_payload_and_reuses_etag_without_downloading_twice() {
    let filename = name(Package::Windows, NEW);
    let checksum_name = format!("{filename}.sha256");
    let body = release(&[asset(&filename, 14), asset(&checksum_name, 15)]);
    let bytes = zip("pod-desktop.exe", b"verified desktop");
    let checksum = format!("{:x}  {filename}\n", Sha256::digest(&bytes)).into_bytes();
    let (base, server) = fixture(vec![
        Reply {
            etag: Some("\"desktop-fixture\""),
            ..Reply::ok("release", body)
        },
        Reply {
            conditional: true,
            status: "304 Not Modified",
            ..Reply::ok("release", Vec::new())
        },
        Reply::ok(&checksum_name, checksum),
        Reply::ok(&filename, bytes),
        Reply {
            conditional: true,
            status: "304 Not Modified",
            ..Reply::ok("release", Vec::new())
        },
    ]);
    let dir = tempdir().unwrap();
    let mut checker =
        Checker::new(Package::Windows, OLD, &format!("{base}release"), &base).unwrap();
    let offered = stage::check(
        &mut checker,
        dir.path(),
        None,
        false,
        stage::extract_windows,
    )
    .unwrap();
    assert!(matches!(offered, Outcome::Available(released_at_ms) if released_at_ms > 0));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let outcome =
        stage::check(&mut checker, dir.path(), None, true, stage::extract_windows).unwrap();
    let Outcome::Ready(staged) = outcome else {
        panic!("verified update was not staged")
    };
    assert_eq!(staged.sha, NEW);
    assert_eq!(fs::read(&staged.payload).unwrap(), b"verified desktop");
    let again = stage::check(
        &mut checker,
        dir.path(),
        Some(&staged.sha),
        true,
        stage::extract_windows,
    )
    .unwrap();
    assert!(matches!(again, Outcome::AlreadyStaged));
    assert_eq!(fs::read_dir(staged.folder.path()).unwrap().count(), 1);
    server.join().unwrap();
}

#[test]
fn corrupted_download_never_becomes_staged() {
    let filename = name(Package::Windows, NEW);
    let checksum_name = format!("{filename}.sha256");
    let (base, server) = fixture(vec![
        Reply::ok(
            "release",
            release(&[asset(&filename, 14), asset(&checksum_name, 15)]),
        ),
        Reply::ok(&checksum_name, "0".repeat(64).into_bytes()),
        Reply::ok(&filename, zip("pod-desktop.exe", b"corrupt")),
    ]);
    let dir = tempdir().unwrap();
    let mut checker =
        Checker::new(Package::Windows, OLD, &format!("{base}release"), &base).unwrap();
    let outcome = stage::check(&mut checker, dir.path(), None, true, |_, _| {
        panic!("must verify before extracting")
    });
    assert!(matches!(outcome, Err(error) if error.to_string().contains("checksum mismatch")));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    server.join().unwrap();
}

#[test]
fn honors_release_rate_limit_before_resending() {
    let (base, server) = fixture(vec![Reply {
        retry_after: Some(120),
        status: "429 Too Many Requests",
        ..Reply::ok("release", Vec::new())
    }]);
    let mut checker =
        Checker::new(Package::Windows, OLD, &format!("{base}release"), &base).unwrap();
    assert!(checker.check().unwrap_err().to_string().contains("429"));
    server.join().unwrap();
    assert!(
        checker
            .check()
            .unwrap_err()
            .to_string()
            .contains("waiting for the server rate limit")
    );
}

#[test]
fn desktop_packages_resolve_under_the_rolling_release() {
    for package in [Package::Mac, Package::Windows] {
        let checker = Checker::github(package, OLD).unwrap();
        let asset = name(package, NEW);
        let url = checker.download_url(&asset).unwrap();
        assert_eq!(
            url.as_str(),
            format!("https://github.com/Maxteabag/pod/releases/download/desktop-builds/{asset}")
        );
    }
}
