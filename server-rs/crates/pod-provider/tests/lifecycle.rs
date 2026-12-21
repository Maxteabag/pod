#![allow(clippy::unwrap_used)]
use clarp_e2e::{
    attestation::{AttestationPolicy, AttestationProofBundle, Evidence},
    hosting::*,
};
use pod_provider::{docker::DockerRuntime, vault::FileVaultStore};
use std::{fs, path::PathBuf, process::Command, sync::Arc, time::Duration};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "podprov-e2e-{}-{}",
            std::process::id(),
            time::OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn revisions_survive_restart_deletion_and_competing_writers() {
    let dir = Scratch::new();
    let store = FileVaultStore::open(&dir.0).unwrap();
    let first = store.put_if_match("a", None, b"x").unwrap();
    let second = store.put_if_match("a", Some(&first), b"x").unwrap();
    assert_ne!(first, second);
    assert_eq!(
        store.put_if_match("a", Some(&first), b"x"),
        Err(StoreError::Conflict)
    );
    store.delete("a").unwrap();
    store.delete("a").unwrap();
    let store = FileVaultStore::open(&dir.0).unwrap();
    assert_eq!(store.get("a").unwrap(), None);
    let third = store.put_if_match("a", None, b"x").unwrap();
    assert_ne!(third, second);
    assert_ne!(third, first);
    assert_eq!(
        store.put_if_match("a", Some(&second), b"stale"),
        Err(StoreError::Conflict)
    );
    std::thread::scope(|scope| {
        let writers: Vec<_> = (0..16)
            .map(|_| {
                scope.spawn(|| {
                    FileVaultStore::open(&dir.0).unwrap().put_if_match(
                        "a",
                        Some(&third),
                        b"current",
                    )
                })
            })
            .collect();
        assert_eq!(
            writers
                .into_iter()
                .map(|w| w.join().unwrap())
                .filter(Result::is_ok)
                .count(),
            1
        );
    });
    assert_eq!(store.get("a").unwrap().unwrap().bytes, b"current");
}

#[test]
fn independently_enrolled_policy_requires_bound_evidence() {
    let policy = AttestationPolicy::AmdSevSnp {
        ark_sha256: [1; 32],
        measurement: [2; 48],
        min_guest_svn: 1,
        min_tcb: [0; 8],
    };
    let proof = AttestationProofBundle {
        version: 1,
        challenge_nonce: [3; 32],
        tunnel_pubkey: [4; 32],
        evidence: Evidence::AmdSevSnp {
            report: "bad".into(),
            vcek: String::new(),
            ask: String::new(),
            ark: String::new(),
        },
    };
    assert!(policy.verify(&proof, &[3; 32], &[4; 32]).is_err());
    assert!(policy.verify(&proof, &[8; 32], &[4; 32]).is_err());
}

fn docker(args: &[&str]) -> String {
    let result = Command::new("docker").args(args).output().unwrap();
    assert!(
        result.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().into()
}
struct Cleanup(String);
impl Drop for Cleanup {
    fn drop(&mut self) {
        for args in [["rm", "-fv", &self.0], ["network", "rm", &self.0]] {
            let _ = Command::new("docker").args(args).output();
        }
    }
}

#[test]
#[ignore = "requires a local Docker daemon and preloaded alpine:3.22"]
fn live_container() {
    let scratch = Scratch::new();
    let id = scratch
        .0
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("podprov-")
        .unwrap();
    let name = format!("podprov-{id}");
    let _guard = Cleanup(name.clone());
    let vault = Arc::new(FileVaultStore::open(scratch.0.join("vault")).unwrap());
    let runtime = DockerRuntime::new(
        scratch.0.join("pods"),
        vault.clone(),
        vec!["sleep".into(), "3600".into()],
        vec![
            "sh".into(),
            "-c".into(),
            r#"test "$POD_DRAIN_GRACE" = 2 && printf 'PODVAULT\001fixture'"#.into(),
        ],
    )
    .unwrap();
    let image = docker(&["image", "inspect", "--format", "{{.Id}}", "alpine:3.22"]);
    let mut digest = [0; 32];
    for (i, b) in digest.iter_mut().enumerate() {
        *b = u8::from_str_radix(&image[7 + i * 2..9 + i * 2], 16).unwrap();
    }
    let spec = PodSpec {
        pod_id: id.into(),
        provider: ProviderKind::LocalSelfHosted,
        image_digest: digest,
        vault_alias: "test".into(),
        wake_policy: WakePolicy {
            idle_cooldown: Duration::ZERO,
            drain_grace: Duration::from_secs(2),
            tier: ResourceTier::Standard,
        },
    };
    runtime.provision(&spec).unwrap();
    assert_eq!(runtime.status(id), Ok(PodStatus::Sleeping));
    runtime.wake(id).unwrap();
    runtime.deliver_token(id, "test-ephemeral").unwrap();
    assert_eq!(runtime.status(id), Ok(PodStatus::Running));
    let inspect = docker(&["inspect", &name]);
    assert!(!inspect.contains("test-ephemeral") && !inspect.contains("test-master-never-forward"));
    let config: serde_json::Value = serde_json::from_str(&inspect).unwrap();
    let host = &config[0]["HostConfig"];
    assert_eq!(host["ReadonlyRootfs"], true);
    assert_eq!(host["Memory"], 2147483648_u64);
    assert_eq!(host["NanoCpus"], 1000000000);
    assert!(docker(&["port", &name]).is_empty());
    assert_eq!(
        docker(&["network", "inspect", "--format", "{{.Internal}}", &name]),
        "true"
    );
    assert_eq!(
        docker(&["exec", &name, "cat", "/run/pod/token"]),
        "test-ephemeral"
    );
    let routes = docker(&["exec", &name, "ip", "route", "show"]);
    assert!(
        !routes.lines().any(|line| line.starts_with("default ")),
        "{routes}"
    );
    docker(&[
        "exec",
        &name,
        "sh",
        "-c",
        "touch /tmp/ok && ! touch /read_only && ! touch /run/pod/write",
    ]);
    runtime.sleep(id).unwrap();
    assert_eq!(runtime.status(id), Ok(PodStatus::Sleeping));
    let checkpoint = vault.get("test").unwrap().unwrap();
    assert_eq!(checkpoint.bytes, b"PODVAULT\x01fixture");
    runtime.wake(id).unwrap();
    assert_eq!(
        docker(&["exec", &name, "cat", "/run/pod/checkpoint"]).as_bytes(),
        checkpoint.bytes
    );
    docker(&["exec", &name, "test", "!", "-e", "/tmp/ok"]);
    vault
        .put_if_match("test", Some(&checkpoint.etag), b"new")
        .unwrap();
    assert_eq!(runtime.sleep(id), Err(RuntimeError::Conflict));
    assert_eq!(runtime.status(id), Ok(PodStatus::Running));
    runtime.destroy(id).unwrap();
    assert_eq!(runtime.status(id), Err(RuntimeError::Missing));
    assert_eq!(vault.get("test").unwrap().unwrap().bytes, b"new");
    assert!(docker(&["ps", "-aq", "--filter", &format!("name={name}")]).is_empty());
}
