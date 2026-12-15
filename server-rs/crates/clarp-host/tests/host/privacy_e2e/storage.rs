use super::*;
use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use clarp_e2e::skr::Policy;
use clarp_e2e::vault::{Kek, Unlock, Vault};
use ring::{digest, rand, signature};
use std::fs;
use std::future::IntoFuture;
use std::path::Path;
use std::process::Output;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const SQL_MARKER: &str = "ECIT-DB-CHECKPOINT-340490";
const SECRET_FILE: &[u8] = b"an-api-token=ECIT-CLOUD-SECRET-140218";
const POLICY: &str = "670fff86714a650a49b58fadc1e90fedae0eb32dd51e34931c1e7a1839c08f6f";
const ALTERED: &str = "770fff86714a650a49b58fadc1e90fedae0eb32dd51e34931c1e7a1839c08f6f";
const MAA: &str = "sharedweu.weu.attest.azure.net";
const ISSUER: &str = "https://sharedweu.weu.attest.azure.net";
const VAULT: &str = "privacy.vault.azure.net";
// Test-only private key in the wire format returned by the sidecar.
const RSA_JWK: &str = include_str!("../../../../clarp-e2e/tests/fixtures/skr-rsa2048.json");
const KID: &str = "pod-test/58e134f16bc6343d34f6d134ad165c59";

fn stopped_database(place: &Place) -> (PathBuf, Value, PathBuf) {
    let host = place.start_with(ADMIN, &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    let server_id = host.get("/server-info")["server_id"].clone();
    let upload = fetch(
        &host,
        ADMIN,
        "POST",
        "/upload",
        &[("X-File-Name", "archive.png")],
        ARTIFACT,
    );
    assert_eq!(upload.status, 200);
    let uploaded: Value = serde_json::from_slice(&upload.body).unwrap();
    let upload = PathBuf::from(uploaded["path"].as_str().unwrap());
    host.kill();

    let db = place.root.join("data/fleet.db");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute("CREATE TABLE privacy_fixture (value TEXT)", [])
        .unwrap();
    connection
        .execute("INSERT INTO privacy_fixture VALUES (?1)", [SQL_MARKER])
        .unwrap();
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    (db, server_id, upload)
}

fn check_database(db: &Path) {
    let db = rusqlite::Connection::open(db).unwrap();
    let marker: String = db
        .query_row("SELECT value FROM privacy_fixture", [], |row| row.get(0))
        .unwrap();
    assert_eq!(marker, SQL_MARKER);
}

fn scan_tree(path: &Path) -> usize {
    fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                return scan_tree(&entry.path());
            }
            assert!(entry.file_type().unwrap().is_file());
            assert_absent(
                &fs::read(entry.path()).unwrap(),
                &[
                    SQL_MARKER.as_bytes(),
                    SECRET_FILE,
                    ARTIFACT,
                    b"SQLite format 3\0",
                ],
            );
            1
        })
        .sum()
}

fn checkpoint(
    place: &Place,
    verb: &str,
    config: &Path,
    record: &str,
    source: &Path,
    destination: &Path,
    options: &[&str],
) -> Output {
    place
        .host_command()
        .args(["e2e", verb])
        .arg(config)
        .arg(record)
        .arg(source)
        .arg(destination)
        .args(options)
        .output()
        .unwrap()
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ciphertext_only_host_state_cold_boot_wrong_key_and_tamper() {
    let place = Place::new("privacy-storage");
    let (db, server_id, upload) = stopped_database(&place);
    let secrets = place.root.join("secrets");
    fs::write(&secrets, SECRET_FILE).unwrap();
    let backing = place.root.join("backing");
    fs::create_dir(&backing).unwrap();
    let restored = Place::new("privacy-restored");
    let restore_dir = restored.root.join("data");
    fs::create_dir(&restore_dir).unwrap();
    let config = place.root.join("recovery-config");
    let recovery_file = place.root.join("recovery");
    fs::write(&recovery_file, [67; 32]).unwrap();
    fs::write(
        &config,
        json!({"recovery_key_file": recovery_file}).to_string(),
    )
    .unwrap();
    for (name, path) in [("fleet.db", db), ("secrets", secrets), ("upload", upload)] {
        let envelope = backing.join(name);
        success(checkpoint(
            &place,
            "seal",
            &config,
            name,
            &path,
            &envelope,
            &[],
        ));
        let output = restore_dir.join(name);
        success(checkpoint(
            &restored,
            "open",
            &config,
            name,
            &envelope,
            &output,
            &["--min-generation", "1"],
        ));
        assert_eq!(fs::read(&path).unwrap(), fs::read(&output).unwrap());
    }
    assert_eq!(scan_tree(&backing), 3);
    check_database(&restore_dir.join("fleet.db"));
    let recovered_host = restored.start_with(ADMIN, &["--launcher", "direct"]);
    assert_eq!(recovered_host.get("/peers"), json!([]));
    assert_eq!(recovered_host.get("/server-info")["server_id"], server_id);

    let envelope = backing.join("fleet.db");
    let rejected = restored.root.join("rejected");
    fs::write(&recovery_file, [68; 32]).unwrap();
    assert!(
        !checkpoint(
            &restored,
            "open",
            &config,
            "fleet.db",
            &envelope,
            &rejected,
            &[]
        )
        .status
        .success()
    );
    assert!(!rejected.exists());
    fs::write(&recovery_file, [67; 32]).unwrap();
    let mut bytes = fs::read(&envelope).unwrap();
    let ciphertext = bytes.len() - 17;
    bytes[ciphertext] ^= 1;
    fs::write(&envelope, bytes).unwrap();
    assert!(
        !checkpoint(
            &restored,
            "open",
            &config,
            "fleet.db",
            &envelope,
            &rejected,
            &[]
        )
        .status
        .success()
    );
    assert!(!rejected.exists());
}

#[derive(Clone, Copy)]
enum Evidence {
    Valid,
    Altered,
    Debug,
    Missing,
    WrongType,
    BadSignature,
    StaleChallenge,
    WrongIssuer,
}

impl Evidence {
    fn claims(self) -> Value {
        let mut claims = json!({
            "x-ms-attestation-type": if matches!(self, Self::WrongType) { "sgx" } else { "sevsnpvm" },
            "x-ms-sevsnpvm-hostdata": if matches!(self, Self::Altered) { ALTERED } else { POLICY },
            "x-ms-compliance-status": "azure-compliant-uvm",
            "x-ms-sevsnpvm-is-debuggable": matches!(self, Self::Debug),
        });
        if matches!(self, Self::Missing) {
            claims
                .as_object_mut()
                .unwrap()
                .remove("x-ms-sevsnpvm-is-debuggable");
        }
        claims
    }
}

struct MockAzure {
    signer: signature::RsaKeyPair,
    evidence: Mutex<(Evidence, Evidence)>,
    release_calls: AtomicU64,
    denials: AtomicU64,
    policy: Value,
}

async fn attest(State(mock): State<Arc<MockAzure>>, Json(request): Json<Value>) -> Json<Value> {
    assert_eq!(request["maa_endpoint"], MAA);
    let runtime = STANDARD
        .decode(request["runtime_data"].as_str().unwrap())
        .unwrap();
    let mode = mock.evidence.lock().unwrap().0;
    let runtime = if matches!(mode, Evidence::StaleChallenge) {
        b"old runtime".as_slice()
    } else {
        &runtime
    };
    let report: String = digest::digest(&digest::SHA256, runtime)
        .as_ref()
        .iter()
        .copied()
        .chain([0; 32])
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut claims = mode.claims();
    claims["iss"] = json!(if matches!(mode, Evidence::WrongIssuer) {
        "https://other.weu.attest.azure.net"
    } else {
        ISSUER
    });
    claims["nbf"] = json!(now.saturating_sub(1));
    claims["exp"] = json!(now + 60);
    claims["x-ms-sevsnpvm-reportdata"] = json!(report);
    let header = json!({"alg":"RS256", "kid":"fixture-maa-key"});
    let signed = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0; mock.signer.public().modulus_len()];
    mock.signer
        .sign(
            &signature::RSA_PKCS1_SHA256,
            &rand::SystemRandom::new(),
            signed.as_bytes(),
            &mut signature,
        )
        .unwrap();
    if matches!(mode, Evidence::BadSignature) {
        signature[0] ^= 1;
    }
    Json(json!({"token":format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))}))
}

async fn release(
    State(mock): State<Arc<MockAzure>>,
    Json(request): Json<Value>,
) -> (StatusCode, Json<Value>) {
    assert_eq!(request["maa_endpoint"], MAA);
    assert_eq!(request["akv_endpoint"], VAULT);
    assert_eq!(request["kid"], KID);
    mock.release_calls.fetch_add(1, Ordering::SeqCst);
    // Key Vault evaluates a second attestation bound to the sidecar's release key.
    // Evaluate the configured AKV policy independently of the Host verifier.
    let attested = mock.evidence.lock().unwrap().1.claims();
    let allowed = mock.policy["anyOf"][0]["allOf"]
        .as_array()
        .unwrap()
        .iter()
        .all(|rule| attested.get(rule["claim"].as_str().unwrap()) == rule.get("equals"));
    if !allowed {
        mock.denials.fetch_add(1, Ordering::SeqCst);
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"release policy rejected"})),
        );
    }
    (StatusCode::OK, Json(json!({"key": RSA_JWK})))
}

fn test_signer(place: &Place) -> signature::RsaKeyPair {
    let output = place
        .command("openssl")
        .args([
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let output = Zeroizing::new(output.stdout);
    let material = String::from_utf8_lossy(&output);
    let contents = material
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect::<String>();
    signature::RsaKeyPair::from_pkcs8(&STANDARD.decode(contents).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn premium_skr_pins_cce_and_rejects_checkpoint_rollback_on_cold_boot() {
    let place = Place::new("privacy-skr");
    let (db, server_id, _) = stopped_database(&place);
    let signer = test_signer(&place);
    let public: signature::RsaPublicKeyComponents<Vec<u8>> = signer.public().into();
    let policy = Policy::try_from(POLICY.to_string()).unwrap();
    let mock = Arc::new(MockAzure {
        signer,
        evidence: Mutex::new((Evidence::Valid, Evidence::Valid)),
        release_calls: AtomicU64::new(0),
        denials: AtomicU64::new(0),
        policy: policy.release_policy(ISSUER),
    });
    assert_eq!(mock.policy["anyOf"][0]["authority"], ISSUER);
    let sidecar = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let skr = json!({
        "sidecar": sidecar.local_addr().unwrap(), "maa_endpoint":MAA,
        "issuer":format!("{ISSUER}/"), "akv_endpoint":VAULT, "kid":KID, "policy":POLICY,
        "maa_key":{"kid":"fixture-maa-key","n": URL_SAFE_NO_PAD.encode(public.n), "e":URL_SAFE_NO_PAD.encode(public.e)}
    });
    let server = tokio::spawn(
        axum::serve(
            sidecar,
            Router::new()
                .route("/attest/maa", post(attest))
                .route("/key/release", post(release))
                .with_state(mock.clone()),
        )
        .into_future(),
    );
    let cfg = place.root.join("managed-config");
    let recovery = place.root.join("recovery");
    fs::write(&recovery, [78; 32]).unwrap();
    let config = json!({"skr": skr, "recovery_key_file": recovery});
    fs::write(&cfg, config.to_string()).unwrap();
    let ciphertext = place.root.join("checkpoint");
    let older = place.root.join("older-checkpoint");
    let older_db = place.root.join("older-fleet.db");
    fs::copy(&db, &older_db).unwrap();
    let connection = rusqlite::Connection::open(&older_db).unwrap();
    connection
        .execute("UPDATE privacy_fixture SET value = 'old state'", [])
        .unwrap();
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    drop(connection);
    for (source, output, generation) in [(&older_db, &older, "4"), (&db, &ciphertext, "5")] {
        success(checkpoint(
            &place,
            "seal",
            &cfg,
            "fleet",
            source,
            output,
            &["--generation", generation, "--alias", "alpha"],
        ));
    }
    let restored = Place::new("privacy-attested-boot");
    fs::create_dir(restored.root.join("data")).unwrap();
    let dest = restored.root.join("data/fleet.db");
    success(checkpoint(
        &restored,
        "open",
        &cfg,
        "fleet",
        &ciphertext,
        &dest,
        &["--min-generation", "5", "--alias", "alpha"],
    ));
    // The older ciphertext is valid under its own generation floor.
    let old_dest = restored.root.join("old-fleet.db");
    success(checkpoint(
        &restored,
        "open",
        &cfg,
        "fleet",
        &older,
        &old_dest,
        &["--min-generation", "4", "--alias", "alpha"],
    ));
    assert_eq!(fs::read(&older_db).unwrap(), fs::read(&old_dest).unwrap());
    let failed = restored.root.join("no-plaintext-on-refusal");
    for (source, output, options) in [
        (
            &older,
            &dest,
            &["--min-generation", "5", "--alias", "alpha"][..],
        ),
        (
            &ciphertext,
            &failed,
            &["--min-generation", "5", "--alias", "beta"][..],
        ),
        (&ciphertext, &failed, &["--min-generation", "5"][..]),
    ] {
        let result = checkpoint(&restored, "open", &cfg, "fleet", source, output, options);
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .contains("checkpoint generation or alias rejected")
        );
        assert!(!failed.exists());
    }
    assert_eq!(fs::read(&db).unwrap(), fs::read(&dest).unwrap());
    let host = restored.start_with(ADMIN, &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    assert_eq!(host.get("/server-info")["server_id"], server_id);
    assert_eq!(mock.release_calls.load(Ordering::SeqCst), 7);

    // Demonstrate that a valid recovery slot exists and that neither 403 silently uses it.
    let recovery = Kek::from_bytes(Zeroizing::new([78; 32]));
    let (_, plain) = Vault::read_checkpoint(
        &ciphertext,
        "fleet",
        Unlock::Recovery(&recovery),
        Some(5),
        Some("alpha"),
    )
    .unwrap();
    assert_eq!(&*plain, &fs::read(&db).unwrap());

    for evidence in [Evidence::Altered, Evidence::Debug] {
        *mock.evidence.lock().unwrap() = (Evidence::Valid, evidence);
        let result = checkpoint(
            &place,
            "open",
            &cfg,
            "fleet",
            &ciphertext,
            &failed,
            &["--min-generation", "5", "--alias", "alpha"],
        );
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("secure key release denied (403)")
        );
        assert!(!failed.exists());
    }
    assert_eq!(mock.denials.load(Ordering::SeqCst), 2);
    let attempts = mock.release_calls.load(Ordering::SeqCst);
    for mode in [
        Evidence::Altered,
        Evidence::Debug,
        Evidence::Missing,
        Evidence::WrongType,
        Evidence::BadSignature,
        Evidence::StaleChallenge,
        Evidence::WrongIssuer,
    ] {
        *mock.evidence.lock().unwrap() = (mode, Evidence::Valid);
        assert!(
            !checkpoint(
                &place,
                "open",
                &cfg,
                "fleet",
                &ciphertext,
                &failed,
                &["--min-generation", "5", "--alias", "alpha"]
            )
            .status
            .success()
        );
        assert!(!failed.exists());
    }
    assert_eq!(mock.release_calls.load(Ordering::SeqCst), attempts);
    server.abort();
}
