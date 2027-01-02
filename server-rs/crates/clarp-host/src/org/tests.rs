use super::*;
use serde_json::json;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::thread;

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _};

fn generate_keypair() -> Result<(Ed25519KeyPair, String), Box<dyn std::error::Error>> {
    let rng = SystemRandom::new();
    let pkcs8 =
        Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "failed to generate Ed25519 keypair")?;
    let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|_| "failed to parse generated Ed25519 pkcs8")?;
    let pub_b64 = encode_base64(pair.public_key().as_ref());
    Ok((pair, pub_b64))
}

fn sign_bundle(
    mut bundle: PolicyBundle,
    pair: &Ed25519KeyPair,
) -> Result<Value, Box<dyn std::error::Error>> {
    bundle.signature = String::new();
    let mut val = serde_json::to_value(&bundle)?;
    let payload = canonical_bundle_payload(&val)?;
    let sig = pair.sign(&payload);
    let sig_b64 = encode_base64(sig.as_ref());
    if let Some(obj) = val.as_object_mut() {
        obj.insert("signature".to_string(), Value::String(sig_b64));
    }
    Ok(val)
}

fn sample_bundle(classification: &str, revision: u64) -> PolicyBundle {
    let skill_content = "# Sales RFP\nNever promise unapproved discounts.\n".to_string();
    let skill_sha = sha256_hex(skill_content.as_bytes());
    PolicyBundle {
        org_id: "org-acme".to_string(),
        revision,
        issued_at: 1_765_000_000_000,
        user_id: "usr-alice".to_string(),
        groups: vec!["sales".to_string()],
        effective_classification: classification.to_string(),
        require_local_stt: false,
        managed_mode: false,
        routing: None,
        org_rules: vec![OrgRule {
            id: "no-external-email".to_string(),
            text: "Never send external emails without approval.".to_string(),
            enforcement: "approval_required".to_string(),
        }],
        group_rules: vec![OrgRule {
            id: "sales-tone".to_string(),
            text: "Cite verified pricing sheets only.".to_string(),
            enforcement: "instruction".to_string(),
        }],
        denied_tools: vec!["shell_exec".to_string(), "danger:*".to_string()],
        denied_domains: vec!["pastebin.com".to_string()],
        skills: vec![OrgSkill {
            name: "sales-rfp".to_string(),
            version: "1.0.0".to_string(),
            scope: "group:sales".to_string(),
            content: skill_content,
            sha256: skill_sha,
            description: "Sales RFP guidelines".to_string(),
            policy: "required".to_string(),
            locked: true,
            enabled: true,
        }],
        mcp_servers: vec![
            OrgMcpServer {
                id: "hubspot".to_string(),
                name: "HubSpot CRM".to_string(),
                transport: "streamable_http".to_string(),
                url: Some("https://mcp.hubspot.internal".to_string()),
                command: None,
                args: Vec::new(),
                scope: "group:sales".to_string(),
                policy: "required".to_string(),
                requires_approval_tools: vec!["send_email".to_string()],
                description: "CRM access".to_string(),
                locked: true,
                auth_mode: "org_gateway".to_string(),
                allowed_tools: Vec::new(),
                enabled: true,
            },
            OrgMcpServer {
                id: "local-calc".to_string(),
                name: "Local Calc".to_string(),
                transport: "stdio".to_string(),
                url: None,
                command: Some("pod-calc-mcp".to_string()),
                args: vec!["--safe".to_string()],
                scope: "org".to_string(),
                policy: "approved".to_string(),
                requires_approval_tools: Vec::new(),
                description: String::new(),
                locked: false,
                auth_mode: String::new(),
                allowed_tools: Vec::new(),
                enabled: true,
            },
            OrgMcpServer {
                id: "banned-tool".to_string(),
                name: "Banned".to_string(),
                transport: "streamable_http".to_string(),
                url: Some("https://banned.example".to_string()),
                command: None,
                args: Vec::new(),
                scope: "org".to_string(),
                policy: "denied".to_string(),
                requires_approval_tools: Vec::new(),
                description: String::new(),
                locked: false,
                auth_mode: String::new(),
                allowed_tools: Vec::new(),
                enabled: true,
            },
        ],
        modules: Default::default(),
        contact_details: Default::default(),
        personal_agent_read: Default::default(),
        signature: String::new(),
    }
}

#[test]
fn ed25519_bundle_fetch_verifies_signature_and_handles_etag_304()
-> Result<(), Box<dyn std::error::Error>> {
    let (pair, pub_b64) = generate_keypair()?;
    let signed = sign_bundle(sample_bundle("confidential_local", 3), &pair)?;
    let body = serde_json::to_string(&signed)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let server_body = body.clone();
    let handle = thread::spawn(move || -> Result<(), String> {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
            let req = String::from_utf8_lossy(&buf[..n]);
            let has_etag = req.lines().any(|line| {
                line.to_ascii_lowercase().starts_with("if-none-match:")
                    && line.contains("\"rev-3\"")
            });
            let resp = if has_etag {
                "HTTP/1.1 304 Not Modified\r\nETag: \"rev-3\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"rev-3\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    server_body.len(),
                    server_body
                )
            };
            stream
                .write_all(resp.as_bytes())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    });

    let cfg = OrgConfig::new(format!("http://{addr}"), "host-tok-123", &pub_b64);
    let mut client = OrgBundleClient::new(cfg);

    let first = client.fetch_bundle()?;
    let BundleFetchOutcome::Updated(bundle) = first else {
        return Err("expected Updated on first fetch".into());
    };
    assert_eq!(bundle.revision, 3);
    assert_eq!(client.cached_etag(), Some("\"rev-3\""));

    let second = client.fetch_bundle()?;
    let BundleFetchOutcome::NotModified(cached) = second else {
        return Err("expected NotModified on second fetch".into());
    };
    assert_eq!(cached.revision, 3);

    let joined = handle
        .join()
        .map_err(|_| "mock server thread panicked".to_string())?;
    joined?;

    // Tampering with the signed payload must fail Ed25519 verification.
    let mut tampered = signed;
    if let Some(obj) = tampered.as_object_mut() {
        obj.insert("effective_classification".to_string(), json!("public"));
    }
    assert_eq!(
        verify_bundle_signature(&tampered, &pub_b64),
        Err(OrgError::SignatureInvalid)
    );
    Ok(())
}

#[test]
fn denied_bundle_cannot_reenable_a_stale_cached_grant() -> Result<(), Box<dyn std::error::Error>> {
    let (pair, key) = generate_keypair()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let origin = format!("http://{}", listener.local_addr()?);
    let body = sign_bundle(sample_bundle("internal", 4), &pair)?.to_string();
    let older = sign_bundle(sample_bundle("internal", 3), &pair)?.to_string();
    let server = thread::spawn(move || -> std::io::Result<()> {
        for (status, text) in [
            (200, body.as_str()),
            (401, ""),
            (304, ""),
            (200, older.as_str()),
        ] {
            let (mut stream, _) = listener.accept()?;
            let mut buf = [0_u8; 4096];
            let _read = stream.read(&mut buf)?;
            write!(
                stream,
                "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nETag: \"v4\"\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )?;
        }
        Ok(())
    });
    let mut client = OrgBundleClient::new(OrgConfig::new(origin, "synthetic", &key));
    let state = OrgState::new();
    state.require_bundle();
    client.refresh(&state)?;
    assert_eq!(state.revision(), 4);
    let generation = state.generation();
    assert!(matches!(
        client.refresh(&state),
        Err(OrgError::HttpStatus(401, _))
    ));
    assert!(state.bundle().is_none());
    assert_ne!(state.generation(), generation);
    assert!(
        state
            .gateway(&crate::config::GatewayConfig::default())
            .profiles_only()
    );
    assert!(client.cached_bundle().is_none());
    assert!(client.cached_etag().is_none());
    assert!(matches!(
        client.fetch_bundle(),
        Err(OrgError::MissingCachedBundle)
    ));
    assert!(matches!(
        client.fetch_bundle(),
        Err(OrgError::RevisionRollback { .. })
    ));
    server.join().map_err(|_| "mock failed")??;
    Ok(())
}

#[test]
fn a_server_the_org_denies_is_taken_from_the_ones_an_agent_chose() {
    let bundle = sample_bundle("internal", 1);
    let chosen = ["Banned-Tool", "hubspot", "my-notes"].map(String::from);
    let given = crate::mcp::allowed(Some(&chosen), Some(&bundle));
    // What the org does not name is the user's own, and stays.
    assert_eq!(given, Some(chosen[1..].to_vec()));
    assert_eq!(
        crate::mcp::allowed(Some(&chosen), None),
        Some(chosen.to_vec())
    );
    assert_eq!(crate::mcp::allowed(None, Some(&bundle)), None);
}

/// The code of this folder, file by file, without its tests.
fn sources(folder: &std::path::Path, found: &mut Vec<(std::path::PathBuf, String)>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                sources(&path, found);
            }
        } else if !matches!(name.as_str(), "tests.rs" | "testing.rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            found.push((path, text));
        }
    }
}

/// Nothing that comes from an organization speaks to an agent in its own conversation, or starts
/// anything as the owner. Where it starts a turn that is a matter of types
/// ([`clarp_org::Outside`]); this sees that nothing here goes around them.
#[test]
fn nothing_an_organization_says_reaches_an_agents_own_conversation() {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/org");
    let mut found = Vec::new();
    sources(&here, &mut found);
    assert!(found.len() > 40, "{}", found.len());
    let mut speaks = Vec::new();
    for (path, text) in &found {
        for as_the_owner in [
            "Origin::User",
            "TrustTier::Owner",
            "CapabilityProfile::full",
        ] {
            assert!(
                !text.contains(as_the_owner),
                "{}: {as_the_owner}",
                path.display()
            );
        }
        if ["Origin::", "Admission::", "conversation::Message"]
            .iter()
            .any(|it| text.contains(it))
        {
            speaks.push(path.strip_prefix(&here).unwrap().to_str().unwrap());
        }
    }
    speaks.sort_unstable();
    // ask.rs: that what the owner said yes to could not be done, in words of this computer's own.
    // rooms/full_access.rs: a teammate's turn in the agent's own conversation, and only where the
    // owner turned room_full_access on.
    assert_eq!(speaks, ["ask.rs", "rooms/full_access.rs"]);
}
