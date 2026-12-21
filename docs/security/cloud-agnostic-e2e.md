# Cloud-independent Pod privacy and hosting

The open core in `Maxteabag/pod` owns verification, tunnel and checkpoint
cryptography, the proof format and adapter contracts. A private control plane
(`pod-cloud`) can schedule compute, bill, fetch evidence and move ciphertext.
It cannot choose the client's trust anchors, approve an image or supply its
own replacement Host identity. See [the privacy model](privacy-and-e2e.md)
for pairing, traffic metadata, model egress and recovery assumptions.

These are Rust library interfaces. Host and client wiring, provider SDKs,
device keychain integration and an export UI are separate work.

## Unified Pod Provider

Official Pod, ECIT Pod and private deployments are instances of the same
Pod Provider. Each runs the same control plane, Confidential Gateway and
enclave runtime with different configuration. Apps and clarp-host must
never branch on provider names or IDs. The compute backend is a separate
choice represented by `hosting::ProviderKind`.

Discover `PodProviderManifest` at `/.well-known/pod-provider.json`. Version 1
uses an opaque `provider_id`, a `display_name` and an HTTPS `control_plane_url`.
Use `auth.methods` to offer `apple`, `google`, `passkey` or `oidc_sso`. The last
requires `auth.oidc` with an exact [OIDC issuer](https://openid.net/specs/openid-connect-discovery-1_0.html#ProviderMetadata)
and public `client_id`. Billing is `user_payg`, `in_app_purchase` or
`org_managed_seat`. Hide paywalls and top-ups for managed seats. An optional
`connector_catalog_url` selects the default catalog. All URLs require HTTPS
and exclude credentials, whitespace and fragments.

**Discovery is untrusted.** Neither `attestation.mode` (`amd_sev_snp` or
`azure_maa`) nor its optional `transparency_log_url` grants trust. Clients
MUST verify hardware evidence against independently enrolled roots and
`AttestationPolicy`. Never use a claimed provider ID to select another
enrollment's credentials or keys. A user's personal and work Pods can coexist
with separate Host IDs, vault aliases and device roots for each
`DeviceWrappedVaultKey`. Every provider uses identical `/e2e/tunnel`,
PODVAULT, `AttestationPolicy`, `PodRuntime` and `VaultStore` contracts.

## Verifying a connection or export

Enroll the Host ID, Ed25519 pin and one `AttestationPolicy` independently.
For the existing v1 `/e2e/tunnel` handshake use the client's fresh raw X25519
public key (last 32 hello bytes) as the unpredictable challenge and the
Host's raw ephemeral X25519 key (first 32 reply bytes) as the tunnel key.
The measured workload must generate and retain that private key and construct
the binding itself. Never expose a service that attests caller-chosen keys.
A launch measurement must cover a boot chain enforcing the approved workload,
including its configuration and access to the report device or MAA sidecar.

An `AttestationProofBundle` is JSON. Its top-level fields are `version` (1),
`challenge_nonce` and `tunnel_pubkey` (each an array of 32 unsigned bytes),
and `evidence`, one of these objects.

- `provider` = `amd_sev_snp`, with `report`, `vcek`, `ask`, `ark` strings.
  Each is base64url without padding over the binary report or DER certificate.
- `provider` = `azure_maa`, with `jwt` containing the compact signed token.

A standalone verifier can deserialize with `serde_json::from_slice` and call
`policy.verify(&proof, &expected_nonce, &expected_key)`. Obtain the expected
values from an independently recorded handshake. Replaying a file alone
cannot prove freshness or possession of the private key. Treat exports as
sensitive because they may identify hardware or reveal deployment metadata.
Verification uses the current clock. Distribute current root pins, revocation
decisions and minimum security versions independently. This offline verifier
does no online revocation lookup.

### Direct AMD SEV-SNP

1. Require exactly 1,184 bytes, versions 2–5, VMPL 0, signature algorithm 1
   and an unmasked VCEK. The supported TCB layout is Milan/Genoa.
2. Match SHA-256 of the DER ARK to the enrolled root fingerprint. Validate
   the VCEK through the supplied ASK to that anchor with webpki and
   RSA-PSS/SHA-384. Check VCEK HWID against CHIP_ID and all eight SPLs
   against REPORTED_TCB. In byte order the SPL suffixes are 1,2,4,5,6,7,3,8
   under `1.3.6.1.4.1.3704.1.3`. HWID is `1.3.6.1.4.1.3704.1.4`.
3. Verify ECDSA P-384/SHA-384 over bytes 0 through 671. The next two
   72-byte little-endian integers are r and s. Require zero padding.
4. Reject DEBUG (policy bit 19), low guest SVN, low reported, current or
   launch TCB (component-wise), or a different 48-byte launch measurement.
   Require REPORT_DATA to equal SHA-512(challenge_nonce || tunnel_pubkey).

See [AMD firmware ABI 56860](https://docs.amd.com/v/u/en-US/56860_PUB_SEV_SNP)
and [AMD key distribution](https://kdsintf.amd.com/vcek/v1/Milan/cert_chain).
GCP Confidential VMs and bare metal need SNP with accessible VCEK evidence.
Other report layouts or endorsement keys require separate support.

### Azure Confidential ACI

Use `maa_runtime_data` for the sidecar. The exact UTF-8 bytes are
`{"pod_tunnel_v1":"<nonce><key>"}` with each placeholder independently
base64url encoded without padding. Send the whole JSON as standard Base64.
The shared SKR verifier checks pinned RS256 key and kid, issuer, nbf, exp,
SNP type, debug disabled, CCE policy digest and signed reportdata equal to
SHA-256 of those bytes followed by 32 zero bytes. MAA is a trusted authority
here. SKR retains its independent release challenge and HSM policy.

## Device-held mode

Keep a dedicated high-entropy 32-byte root in the paired device's keychain
or obtain it from a passkey PRF. `DeviceWrappedVaultKey::generate` wraps a
fresh checkpoint KEK using PODVAULT's per-wrap random 32-byte salt,
HKDF-SHA256 and ChaCha20-Poly1305. The domain, Host ID and vault alias
authenticate the wrap. Persist the versioned wrapped object before use.

`ClientHandshake::finish_attested` verifies the evidence and pinned handshake
and owns the resulting session. Only this `AttestedTunnel` can be passed to
`seal_release`. It returns an encrypted inner POST to `/e2e/device-key`
with the paired bearer and raw 32-byte KEK. This is a proposed inner request.
A future Host handler must accept it exclusively through the tunnel, enforce
pairing and authorization, and keep the key only in confidential memory.
Bind each Host to its configured alias and check a separately trusted minimum
generation on restore. Erase keys when stopping compute.

Use the existing recovery slot alone for device custody via
`Vault::create_checkpoint(None, Some(&kek), ...)` and `Unlock::Recovery`.
No PODVAULT format change is needed. SKR remains a distinct mode. Enabling
both slots gives either key access. Device-only cold start requires the
device, and loss of the sole root makes the snapshot unrecoverable.

## Adapter contracts

Both traits use synchronous, thread-safe calls. Run blocking adapters on
workers. `ProviderKind` selects AzureConfidentialAci, GcpConfidentialVm,
BareMetalSevSnp or LocalSelfHosted. Selection grants no attestation trust.

- `PodRuntime::provision(&PodSpec)` receives Pod ID, provider, image digest,
  vault alias and `WakePolicy` (idle cooldown, drain grace and Standard
  1 vCPU / 2 GiB or Power 4 vCPU / 8 GiB). `wake(id)`, `sleep(id)` and
  `destroy(id)` return unit or `RuntimeError`. `status(id)` returns
  `PodStatus` or that error. Serialize lifecycle changes per Pod. After
  idle cooldown, drain, commit a checkpoint and only then stop compute.
  A failed commit blocks sleep. Destroy leaves vault removal explicit.
- `VaultStore::get(alias)` returns optional `VaultObject { etag, bytes }`.
  `put_if_match(alias, expected_etag, bytes)` atomically creates only when
  absent for None, or replaces only the specified revision for Some.
  Return a fresh opaque revision or `StoreError::Conflict` on mismatch.
  `delete(alias)` is unconditional and idempotent. All operations can fail
  with `StoreError`. `MemoryVaultStore` models these semantics. Blob, GCS
  and S3-compatible adapters need atomic preconditions and revisions that
  survive identical writes and delete/recreate without reuse. A content
  hash alone is insufficient. CAS cannot detect malicious storage rollback.
