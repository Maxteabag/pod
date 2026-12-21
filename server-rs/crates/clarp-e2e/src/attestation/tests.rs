#![allow(clippy::unwrap_used)]
use super::*;
use crate::{
    device_key::{DeviceRoot, DeviceWrappedVaultKey},
    tunnel::{ClientHandshake, HostIdentity, http::Request},
    vault::{Kek, Unlock, Vault},
};
use ring::{
    digest::{SHA256, SHA512, digest},
    rand::SystemRandom,
    signature,
};
use serde_json::json;
use zeroize::Zeroizing;

// Synthetic, test-only RSA-PSS ARK -> ASK -> P384 VCEK and unrelated JWT signer.
// The fixture contains disposable PKCS#8 signing keys. No network or sidecar needed.
#[derive(Deserialize)]
struct Fixture {
    ark: String,
    ask: String,
    vcek: String,
    signer: String,
    jwt_signer: String,
    n: String,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("../../tests/fixtures/attestation.json")).unwrap()
}

const TCB: [u8; 8] = [2, 3, 0, 0, 0, 0, 4, 137];
const NONCE: [u8; 32] = [1; 32];
const PUBLIC: [u8; 32] = [2; 32];

fn policy() -> AttestationPolicy {
    AttestationPolicy::AmdSevSnp {
        ark_sha256: digest(&SHA256, &decode(&fixture().ark).unwrap())
            .as_ref()
            .try_into()
            .unwrap(),
        measurement: [42; 48],
        min_guest_svn: 7,
        min_tcb: TCB,
    }
}

fn signed(
    nonce: [u8; 32],
    public: [u8; 32],
    change: impl FnOnce(&mut [u8]),
) -> AttestationProofBundle {
    let f = fixture();
    let mut bytes = [0u8; 1184];
    bytes[0] = 2;
    bytes[4] = 7;
    bytes[10] = 3;
    bytes[52] = 1;
    for offset in [56, 384, 480, 496] {
        bytes[offset..offset + 8].copy_from_slice(&TCB);
    }
    bytes[80..144].copy_from_slice(digest(&SHA512, &[nonce, public].concat()).as_ref());
    bytes[144..192].fill(42);
    bytes[416..480].fill(0xab);
    change(&mut bytes);
    let rng = SystemRandom::new();
    let signer = signature::EcdsaKeyPair::from_pkcs8(
        &signature::ECDSA_P384_SHA384_FIXED_SIGNING,
        &decode(&f.signer).unwrap(),
        &rng,
    )
    .unwrap();
    let sig = signer.sign(&rng, &bytes[..672]).unwrap();
    for (i, b) in sig.as_ref().iter().enumerate() {
        bytes[672 + 72 * (i / 48) + 47 - i % 48] = *b;
    }
    AttestationProofBundle {
        version: 1,
        challenge_nonce: nonce,
        tunnel_pubkey: public,
        evidence: Evidence::AmdSevSnp {
            report: URL_SAFE_NO_PAD.encode(bytes),
            ark: f.ark,
            ask: f.ask,
            vcek: f.vcek,
        },
    }
}

#[test]
fn exported_proof_round_trips_and_checks_signed_fields() {
    let encoded = serde_json::to_vec(&signed(NONCE, PUBLIC, |_| {})).unwrap();
    let proof = serde_json::from_slice(&encoded).unwrap();
    let verified = policy().verify(&proof, &NONCE, &PUBLIC).unwrap();
    assert_eq!(verified.provider(), AttestationProvider::AmdSevSnp);
    let report = verified.report().unwrap();
    assert_eq!(report.version, 2);
    assert_eq!(report.guest_svn, 7);
    assert_eq!(report.reported_tcb, TCB);
    assert_eq!(report.chip_id, [0xab; 64]);
    assert!(policy().verify(&proof, &[3; 32], &PUBLIC).is_err());
    assert!(policy().verify(&proof, &NONCE, &[4; 32]).is_err());
}

#[test]
fn authentic_but_unacceptable_reports_fail_closed() {
    // Re-sign after each change, so signature failure cannot mask a missing check.
    for (offset, value) in [
        (0, 1),
        (4, 6),
        (10, 11),
        (48, 1),
        (52, 2),
        (72, 4),
        (56, 1),
        (80, 0xff),
        (144, 41),
        (384, 3),
        (416, 0),
        (502, 3),
    ] {
        let proof = signed(NONCE, PUBLIC, |b| b[offset] = value);
        assert!(
            matches!(policy().verify(&proof, &NONCE, &PUBLIC), Err(Error::Policy)),
            "{offset}"
        );
    }
    for (nonce, key) in [([3; 32], PUBLIC), (NONCE, [4; 32])] {
        let mut proof = signed(nonce, key, |_| {});
        proof.challenge_nonce = NONCE;
        proof.tunnel_pubkey = PUBLIC;
        assert!(matches!(
            policy().verify(&proof, &NONCE, &PUBLIC),
            Err(Error::Policy)
        ));
    }
}

#[test]
fn tampering_with_chain_report_or_signature_is_rejected() {
    for field in [
        "ark",
        "ask",
        "vcek",
        "report",
        "padding",
        "truncated",
        "body",
    ] {
        let mut proof = signed(NONCE, PUBLIC, |_| {});
        let Evidence::AmdSevSnp {
            report,
            vcek,
            ask,
            ark,
        } = &mut proof.evidence
        else {
            unreachable!()
        };
        let value = match field {
            "ark" => ark,
            "ask" => ask,
            "vcek" => vcek,
            _ => report,
        };
        let mut bytes = decode(value).unwrap();
        match field {
            "report" => bytes[672] ^= 1,
            "truncated" => bytes.truncate(1183),
            "body" => bytes[193] ^= 1,
            _ => *bytes.last_mut().unwrap() ^= 1,
        }
        *value = URL_SAFE_NO_PAD.encode(bytes);
        assert!(policy().verify(&proof, &NONCE, &PUBLIC).is_err(), "{field}");
    }
}

#[test]
fn signed_maa_jwt_requires_same_runtime_binding_and_pinned_authority() {
    let f = fixture();
    let issuer = "https://example.attest.azure.net";
    let azure = AttestationPolicy::AzureMaa {
        issuer: issuer.into(),
        key: skr::MaaKey {
            kid: "pin".into(),
            n: f.n,
            e: "AQAB".into(),
        },
        policy: skr::Policy::try_from("ab".repeat(32)).unwrap(),
    };
    let runtime = maa_runtime_data(&NONCE, &PUBLIC);
    let hash: String = digest(&SHA256, &runtime)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let payload = json!({
        "iss":issuer,"nbf":1,"exp":4102444800u64,
        "x-ms-attestation-type":"sevsnpvm","x-ms-sevsnpvm-is-debuggable":false,
        "x-ms-sevsnpvm-hostdata":"ab".repeat(32),
        "x-ms-sevsnpvm-reportdata": hash + &"00".repeat(32)
    });
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"pin"}"#);
    let msg = format!("{header}.{}", URL_SAFE_NO_PAD.encode(payload.to_string()));
    let signer = signature::RsaKeyPair::from_pkcs8(&decode(&f.jwt_signer).unwrap()).unwrap();
    let mut sig = [0; 256];
    signer
        .sign(
            &signature::RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            msg.as_bytes(),
            &mut sig,
        )
        .unwrap();
    let mut proof = AttestationProofBundle {
        version: 1,
        challenge_nonce: NONCE,
        tunnel_pubkey: PUBLIC,
        evidence: Evidence::AzureMaa {
            jwt: format!("{msg}.{}", URL_SAFE_NO_PAD.encode(sig)),
        },
    };
    assert_eq!(
        azure.verify(&proof, &NONCE, &PUBLIC).unwrap().provider(),
        AttestationProvider::AzureMaa
    );
    assert!(policy().verify(&proof, &NONCE, &PUBLIC).is_err());
    proof.challenge_nonce = PUBLIC;
    assert!(azure.verify(&proof, &PUBLIC, &PUBLIC).is_err());
    proof.challenge_nonce = NONCE;
    sig[0] ^= 1;
    proof.evidence = Evidence::AzureMaa {
        jwt: format!("{msg}.{}", URL_SAFE_NO_PAD.encode(sig)),
    };
    assert!(matches!(
        azure.verify(&proof, &NONCE, &PUBLIC),
        Err(Error::Authentication)
    ));
}

#[test]
fn device_release_is_bound_to_the_authenticated_handshake_and_vault() {
    let host = HostIdentity::generate().unwrap();
    let start = || ClientHandshake::start("pod", host.public_key().unwrap()).unwrap();
    let bad_client = start();
    let (mut bad_reply, _) = host.accept("pod", bad_client.hello()).unwrap();
    let valid_report = signed(
        *bad_client.attestation_context().unwrap().1,
        bad_reply[..32].try_into().unwrap(),
        |_| {},
    );
    bad_reply[32] ^= 1;
    assert!(matches!(
        bad_client.finish_attested(&bad_reply, &policy(), &valid_report),
        Err(Error::Authentication)
    ));
    let client = start();
    let (reply, mut server) = host.accept("pod", client.hello()).unwrap();
    let proof = signed(
        *client.attestation_context().unwrap().1,
        reply[..32].try_into().unwrap(),
        |_| {},
    );
    assert!(start().finish_attested(&reply, &policy(), &proof).is_err());
    let mut tunnel = client.finish_attested(&reply, &policy(), &proof).unwrap();
    let root = DeviceRoot::from_bytes(crate::random_secret().unwrap());
    let other = DeviceRoot::from_bytes(crate::random_secret().unwrap());
    let wrapped = DeviceWrappedVaultKey::generate(&root, "pod", "a").unwrap();
    let mut json = serde_json::to_value(&wrapped).unwrap();
    json["wrapped"][0] = json!(json["wrapped"][0].as_u64().unwrap() ^ 1);
    let forged: DeviceWrappedVaultKey = serde_json::from_value(json).unwrap();
    let foreign = DeviceWrappedVaultKey::generate(&root, "pod2", "a").unwrap();
    for (slot, device, alias) in [
        (&wrapped, &other, "a"),
        (&wrapped, &root, "b"),
        (&forged, &root, "a"),
        (&foreign, &root, "a"),
    ] {
        assert!(matches!(
            slot.seal_release(device, alias, "paired", &mut tunnel),
            Err(Error::Authentication)
        ));
    }
    let mut receive = || {
        let frame = wrapped
            .seal_release(&root, "a", "paired", &mut tunnel)
            .unwrap();
        let msg = server.open(&frame).unwrap();
        let (req, body) = Request::decode(&msg).unwrap();
        assert_eq!(req.path, "/e2e/device-key");
        assert_eq!(req.bearer, "paired");
        let mut secret = Zeroizing::new([0; 32]);
        secret.copy_from_slice(body);
        Kek::from_bytes(secret)
    };
    let file = std::env::temp_dir().join(format!(
        "pod-device-{:x}",
        u128::from_be_bytes(crate::random().unwrap())
    ));
    Vault::create_checkpoint(None, Some(&receive()), 1, Some("a"))
        .unwrap()
        .write(&file, "record", b"state")
        .unwrap();
    let (_, data) = Vault::read_checkpoint(
        &file,
        "record",
        Unlock::Recovery(&receive()),
        Some(1),
        Some("a"),
    )
    .unwrap();
    std::fs::remove_file(file).unwrap();
    assert_eq!(&*data, b"state");
}

#[test]
fn matching_discovery_mode_cannot_override_an_enrolled_root() {
    let manifest: crate::PodProviderManifest = serde_json::from_value(json!({
        "version": 1, "provider_id": "example", "display_name": "Example",
        "control_plane_url": "https://control.example",
        "auth": {"methods":["passkey"]}, "billing":"org_managed_seat",
        "attestation": {"mode":"amd_sev_snp", "transparency_log_url":"https://log.example"}
    }))
    .unwrap();
    assert_eq!(
        manifest.attestation.mode,
        crate::provider::AdvertisedMode::AmdSevSnp
    );
    let proof = signed(NONCE, PUBLIC, |_| {});
    policy().verify(&proof, &NONCE, &PUBLIC).unwrap();
    let mut enrolled = policy();
    let AttestationPolicy::AmdSevSnp { ark_sha256, .. } = &mut enrolled else {
        unreachable!()
    };
    ark_sha256[0] ^= 1;
    assert!(matches!(
        enrolled.verify(&proof, &NONCE, &PUBLIC),
        Err(Error::Policy)
    ));
}
