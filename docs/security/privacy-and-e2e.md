# Pod privacy and end-to-end encryption

Pod’s client-to-Host privacy boundary ends at the Host process that runs the agent. A
Managed Host can preserve that boundary against the relay, storage operators and the
subscription operator when the client pins the correct Host identity and the deployment
uses a confidential container group with an enforced, independently approved policy.
Transport, storage, attestation and model routing each protect a different part of the
data path.

## Threat model

- **Relay or Org reverse proxy.** The carrier can read and modify outer HTTP and
  WebSocket traffic, delay, reorder or drop messages, and deny service. The encrypted
  WebSocket carries the application path, device bearer, request, reply, and uploaded
  bytes inside the tunnel. The carrier can still observe its own authentication and
  routing identifiers, the handshake, packet sizes and timing. The device bearer is
  distinct from any credential a deployment requires for access to the carrier.
- **Azure or other cloud Storage Account Admin.** A backing share or blob export contains
  encrypted records, their wrapped DEKs, key identifiers and sizes. Storage can withhold,
  delete or replay an older authenticated checkpoint. Restore rejects generations
  below the minimum supplied by the deployment. Keep that minimum in independent,
  rollback-resistant trusted state. Include any WAL, secrets, upload files, agent workspaces
  and shims’ spools in the appropriate storage policy.
- **Cloud Subscription Owner or hypervisor.** AMD SEV-SNP and Azure C-ACI protect the
  guest’s in-use data and enforce the CCE policy subject to their hardware, firmware,
  utility VM and Microsoft Azure Attestation trust boundaries. A subscription owner who
  can also change the independent attestation authority or release policy, enroll a
  substituted Host identity, load executable code through a permitted mount or input,
  or read an enabled recovery KEK is inside the trust boundary. The owner can always
  terminate or deny service to a workload. TEE compromise, side-channel resistance,
  and compromised clients, Hosts, or approved sidecars are outside these guarantees.
- **LLM egress.** With Local routing all prompt processing and related tool, document,
  speech and inference traffic must stay inside the deployment’s approved boundary.
  Prefer running the model within that boundary for the strongest claim. EU routing
  permits a configured EU processor to see the inputs it needs. Global routing permits
  the selected external processor to do the same and may move data outside the EU.
  A confidential Host protects data up to authorized egress. It cannot impose residency,
  retention or model-training policy on a processor. Unguarded tools, providers and
  logs have their own egress and need enforcement in deployment policy.

## Transport v1

`clarp-host e2e keygen FILE` provisions 32 random Ed25519 seed bytes in a new mode-0600
file and prints the public key as base64url without padding. `clarp-host e2e public-key
FILE` reads back that pin. Keep the seed with trusted Host state and distribute the
public key and exact Host ID over an authenticated channel during enrollment. A pin
first fetched through an untrusted carrier offers no protection against that carrier.
Identity rotation requires re-enrollment. Pairing itself uses an already trusted
channel and remains separate from this socket.

Set `POD_E2E_IDENTITY_FILE` at Host startup to enable `GET /e2e/tunnel` as a binary
WebSocket upgrade. The Host must have an administrator token configured and accept
paired device tokens. Host contract 256 advertises `e2e_tunnel_v1` when enabled. The
direct socket and the Host’s relay connector share the same socket handler. A reverse
proxy must pass the upgrade and binary frames through.

For enclave deployments, write the administrator token to a mode-0600 file on
enclave-private tmpfs and set `CLARP_HOST_TOKEN_FILE` to its path. Leave
`CLARP_HOST_TOKEN` unset. The Host accepts files of up to 4096 bytes and strips
trailing CR and LF. With `CLARP_HOST_TOKEN` unset or empty, an empty file path
or an unreadable, empty, oversized or non-UTF-8 file prevents startup. Setting
both variables to non-empty values also prevents startup. The Host removes
`CLARP_HOST_TOKEN_FILE` from child process environments.

The signed ephemeral-DH handshake uses X25519, Ed25519 and SHA-256. There are two
messages:

1. The client sends version byte `01`, one byte of Host ID length, the UTF-8 Host ID
   (1–64 bytes) and a freshly generated 32-byte client X25519 public key.
2. The Host sends its fresh 32-byte X25519 public key and a 64-byte Ed25519 signature
   over `SHA256("Pod E2E tunnel v1" || client_hello || host_ephemeral || host_pin)`.
   The client verifies the signature with the enrolled Ed25519 key before sending any
   application data. Both reject an invalid X25519 agreement. The first 16 bytes of
   the transcript hash form the session ID.

HKDF-SHA256 extracts from the ephemeral shared secret using the full transcript hash
as salt. Separate expansions with info `"Pod E2E tunnel v1" || direction_byte` yield
32-byte traffic keys. Direction 0 is client to Host, direction 1 Host to client.
Client authentication comes from an existing paired device bearer inside each
encrypted request, under the Host’s normal device scopes and revocations. A completed
handshake alone grants no access. Later disclosure of the Host signing seed cannot
recover previous traffic keys from captures.

Each frame contains the version, the length-prefixed Host ID, the 16-byte session ID,
an unsigned 64-bit big-endian sequence, and ChaCha20-Poly1305 ciphertext with a
16-byte tag. The 96-bit nonce is four zero bytes and that direction’s sequence.
Associated data is the tunnel domain, the direction byte, and the entire clear
header. Both directions start at zero and require the exact next sequence. A
framing, authentication, replay, or sequence error destroys the session. An
incomplete application exchange fails when its socket closes or deadline expires.
Clients start a new handshake after disconnect and use the underlying API’s delivery
receipts when the outcome of a mutating request is uncertain.

The inner message is a u16 big-endian length, UTF-8 JSON metadata, then raw body bytes.
Request metadata has `method`, `path`, `bearer`, optional `content_type`, and
optional `upload_session`, `upload_name` and `upload_id` for `POST /upload`.
Reply metadata has `status` and optional `content_type`. This version carries
sequential, bounded request/response exchanges, up to 1 MiB on the socket. SSE,
nested socket upgrades and larger bodies require another transport contract. The
encrypted path does not infer locality from carrier addresses. Native clients
need an implementation before they can use this endpoint. Existing routes remain
available on a normally configured Host. A privacy-enforcing deployment exposes
the tunnel through public ingress, provisions pairings privately and forbids
clients to fall back to a clear application request.

## Storage and key hierarchy

- The **Host signing seed** authenticates the ephemeral handshake and is separate
  from the storage keys. A Managed Host keeps it inside encrypted Host state or
  provisions it to an independently authenticated confidential workload.
- The **DEK** is 256 random bits, created inside the trusted boundary when a vault
  is initialized. A vault can seal independent records. The offline Host command
  creates a fresh vault for each checkpoint.
- The **SKR KEK** comes from a versioned exportable RSA-HSM key in Azure Key Vault
  Premium or a 256-bit exportable `oct-HSM` key in Azure Managed HSM. Both require
  an immutable release policy. The SKR sidecar unwraps the release under an ephemeral
  RSA key bound to its own MAA attestation inside the confidential group and returns
  the private JWK over loopback. For RSA, Pod derives 32 bytes with HKDF-SHA256, salt
  `clarp-e2e-skr-rsa-v1`, and info `kek || vault hostname || versioned kid`. The input
  is `d`, `p`, then `q`, each preceded by its four-byte big-endian length. The modulus
  must be at least 2048 bits, and the decoded private components must be at least
  256, 128 and 128 bytes respectively. Derivation requires the private components
  from release. Vault decrypt or unwrap permissions alone do not return them. Pod
  uses the octet key bytes directly for Managed HSM. Grant the workload release
  and provision a distinct versioned key per Host.
- The optional **recovery KEK** is a separately generated 256-bit random secret
  held by the user. Its DEK slot is an independent way to recover the record and
  therefore expands the trust boundary. A managed restore never tries recovery
  after a failed release. To recover deliberately, supply a separate configuration
  containing the recovery file and no SKR configuration.

The envelope records a random 128-bit vault ID, a versioned HSM key identifier when
used, independent authenticated DEK wraps for the configured slots, and any checkpoint
generation and alias. For each
wrap or record, HKDF-SHA256 combines the KEK or DEK with a fresh 32-byte random salt
and domain-separated associated data to derive a one-use ChaCha20-Poly1305 key
with a zero nonce. Wraps authenticate the vault ID, slot kind and HSM key identifier.
Record encryption authenticates the complete versioned envelope and a caller-supplied
logical record ID. Use a distinct alias for each Host and a record ID for each
record purpose so a shared recovery KEK cannot authorize substitution between Hosts.
Use a non-secret alias because the envelope is visible to backing storage.
Opening authenticates the selected slot and entire record before returning any plaintext. Keys and owned sensitive buffers use zeroizing storage.
The cryptographic library, HTTP stack, allocator, operating system and application
handlers may make transient copies.

`clarp-host e2e seal CONFIG RECORD SOURCE DESTINATION [--generation N] [--alias NAME]`
and `clarp-host e2e open CONFIG RECORD SOURCE DESTINATION [--min-generation N]
[--alias NAME]` operate on one regular file of up to 128 MiB. Seal defaults to
generation 1. Open requires the same alias used at seal time. Open can read
legacy checkpoints with neither option, and rejects them when given a minimum
generation or alias. Use the upgraded opener for newly sealed files.
A file can be a consistent offline SQLite checkpoint, an archive of a quiesced
data directory, a secret bundle, or a binary upload. Store only the encrypted output
on the backing share. Sealing writes a ciphertext-only temporary file on the
destination filesystem, flushes it and atomically renames it into place. Filesystem
crash durability depends on the filesystem honoring sync and rename. The operator
keeps the plaintext snapshot and restore destinations on a private memory-backed
or independently encrypted filesystem within the Host’s trust boundary. For
rollback protection, assign strictly increasing generations per alias and record
and advance the trusted minimum as part of publishing each durable checkpoint.
Boot must obtain both the minimum and alias from trusted configuration so backing
storage cannot supply them alongside its chosen ciphertext.

Confidential boot must run the configured `e2e open` successfully before starting
the Host with the restored data. The approved boot command and mount policy must
require that result. Checkpoint tooling does not automatically encrypt the live
SQLite, WAL, media, log or work directory. A production deployment must keep those
paths inside the boundary and provide checkpoint scheduling, volume provisioning,
backup retention and restore orchestration. Seal a consistent database snapshot,
using a stopped Host with its WAL checkpointed or a proper SQLite backup.

## Azure attestation and Secure Key Release

Checkpoint configuration accepts `recovery_key_file`, pointing to a raw 32-byte
file, and an optional `skr` object:

```json
{
  "skr": {
    "sidecar": "127.0.0.1:8080",
    "maa_endpoint": "sharedweu.weu.attest.azure.net",
    "issuer": "https://sharedweu.weu.attest.azure.net",
    "akv_endpoint": "privacy.vault.azure.net",
    "kid": "pod-privacy-key/0123456789abcdef0123456789abcdef",
    "policy": "<64 lowercase hexadecimal characters>",
    "maa_key": {"kid": "<pinned signing key id>", "n": "<base64url modulus>", "e": "AQAB"}
  }
}
```

Pin the config and MAA key from an independent trusted provisioning channel. Use
the issuer's OpenID configuration to locate its JWKS and provision the matching
RSA `kid`, `n`, and `e` in `skr.maa_key`. The CLI reads the pin from that configuration.
When MAA rotates the signing key, update the pin through that channel before restarting.
The client disables ambient proxies and redirects and limits requests to the
configured loopback sidecar. Only approved workloads may share its network
namespace. The sidecar talks to MAA and the configured `.vault.azure.net` or
`.managedhsm.azure.net` endpoint over HTTPS using its authorized workload identity.

Before requesting release, Pod calls `POST /attest/maa` with fresh, unpredictable
runtime data encoded in standard Base64, verifies the RS256 JWT with the pinned
MAA public key, and checks issuer, time window and the signed `reportdata` binding
to SHA-256 of its runtime data followed by 32 zero bytes. Issuer comparison accepts
one optional trailing slash. The report data comparison accepts either hex case.
The Host also checks that:

- `x-ms-attestation-type` is exactly `sevsnpvm`.
- `x-ms-sevsnpvm-is-debuggable` is the JSON boolean `false`.
- `x-ms-sevsnpvm-hostdata` is exactly the approved, lowercase SHA-256 CCE policy digest.

Missing, malformed, stale, or mismatched claims abort before key release. Pod never
follows a key URL from the JWT. It next calls `POST /key/release`. The sidecar
performs a fresh attestation with an ephemeral release key and the HSM independently
enforces the same three-condition predicate for the configured MAA issuer. Configure
the HSM release policy with `anyOf` containing one authority and an `allOf` over those
three claims. Azure C-ACI also reports `x-ms-compliance-status` as
`azure-compliant-uvm`, which can be added to the Azure key's release policy.
Use an independently owned immutable policy on the exact key version. The client
rejects an HTTP release error or a JWK that fails the key-type and size checks above.

CCE policy generation and review must cover all images and their resolved layers,
entrypoints, arguments, environment, mounts, exec and debug rules, writable code
paths and sidecars. An OCI manifest digest and a CCE policy digest are different
values. Verify the former, generate restrictive enforcement policy from that
approved image and the other deployment inputs, then independently pin the
resulting CCE policy digest. An image signature alone does not attest a running
instance or establish the client’s Host identity pin.

[Azure C-ACI attestation](https://learn.microsoft.com/en-us/azure/container-instances/confidential-containers-attestation-concepts) ·
[Managed HSM release policy](https://learn.microsoft.com/en-us/azure/key-vault/managed-hsm/policy-grammar) ·
[Microsoft SKR sidecar REST API](https://github.com/microsoft/confidential-sidecar-containers/tree/main/cmd/skr)

## Signed release and verification

The main Host release assembles an amd64 OCI image from that run’s verified
Host/shim artifact. The container job signs the registry’s returned SHA-256
digest with keyless Cosign using GitHub OIDC, verifies its own signature and
publishes `host-image-digest.txt` after verification. For policy generation,
verify the reference from that artifact with the exact producer identity:

```sh
cosign verify \
  --certificate-identity 'https://github.com/Maxteabag/pod/.github/workflows/host-release.yml@refs/heads/main' \
  --certificate-oidc-issuer 'https://token.actions.githubusercontent.com' \
  "$(cat host-image-digest.txt)"
```

The verification suite records actual TCP traffic between a real Host and a
WebSocket client and scans a real backing directory. The agent’s model response
comes from a deterministic Codex fixture to keep the test offline. The HTTP SKR
test uses signed attestation fixtures and a local mock of the Key Vault Premium
sidecar release. It checks the Host’s real checkpoint CLI and SQLite cold boot,
including rejection of an older valid generation, the wrong alias, and a denied
release. Actual Azure hardware attestation, cloud IAM,
native-client rollout, and the main-only GHCR signing release require their
respective environments. [Sigstore keyless CI signing](https://docs.sigstore.dev/quickstart/quickstart-ci/)
