# Organization compliance profiles

An organization owner or administrator selects checks in Organization
settings on Desktop or iOS, or through the Org API or CLI. The dashboard
separates observed settings from owner reviews. A profile starts empty.
Selecting a profile never changes runtime behavior by itself.

**Scope.** Pack mappings are suggested operational checks. A finding
describes the selected rule and its evidence. It cannot establish the
applicability of a statute, the effectiveness of a control outside its
observed scope, certification or a legal breach. In particular, a
`compliant` row means that one rule passed at the observation time. An
empty list provides no assurance.

## Find the next action

Run the offline reference from any standalone copy of the updated CLI.
It needs no configuration, network or credentials.

```sh
scripts/pod-ctl compliance guide --framework eu_ai_act
scripts/pod-ctl compliance guide --framework iso_27001 --json
scripts/pod-ctl compliance guide --framework custom
```

Omit the filter for all seven packs and custom rules. A star in a setting key
stands for a resource identifier. The guide includes conditional checks such
as group overrides, configured thresholds and published templates. It has no
knowledge of your organization or which fixes are available.

For the live checklist, set `POD_ORG_URL` and `POD_ORG_TOKEN` as described in
[Pod control CLI](pod-ctl.md). These commands only read posture.

```sh
scripts/pod-ctl compliance checklist --framework gdpr --only-flagged
scripts/pod-ctl compliance checklist --json
scripts/pod-ctl compliance status --human
```

`status` defaults to the original JSON. Its `--human` and `--text` forms show
the full checklist. Both new commands default to text and support `--json`
with a `frameworks` array containing each group's `controls`. Shared checks
appear in each applicable group. Counts include passing controls even under
`--only-flagged`. A warning needs investigation, including when collector
evidence is missing. A sign-off needs an actual review.

On Desktop, open Org Settings and click a selected framework name to see all
its findings. The checkbox edits the profile separately. Use Open tab for
the related editor or Fix to review a specific change before confirming it.
For example, a payroll analyst might otherwise send customer records to a
personal model. With managed routing, the default payroll route can use the
approved EU AI Gateway. Review individual grants separately.

Newer Org servers include optional `where_to_change`, `target_tab`, `action_steps`,
`example_risk` and `example_compliant` on diagnostics. Redacted findings omit
guidance. Only the exact server remediation action authorizes a Fix offer.
After changing the built-in guidance catalog, run
`python3 org-rs/tools/embed-guide.py` to refresh the standalone CLI.

## Choose settings

Use a signed-in administrator's device token, as described in
[Pod control CLI](pod-ctl.md). The following commands emit JSON by default.

```sh
scripts/pod-ctl compliance status --json
scripts/pod-ctl compliance frameworks set eu_ai_act,gdpr,iso_27001,iso_42001
scripts/pod-ctl compliance apply-fixes --dry-run > preview.json
cat preview.json
scripts/pod-ctl compliance apply-fixes --apply --plan preview.json
scripts/pod-ctl compliance status --json
```

The selection command replaces the list. An empty quoted argument clears
it. Removing a framework deletes its recorded reviews, including expired
ones. Use `pod-ctl compliance frameworks set gdpr --dry-run` to preview
the selection and `reviews_to_remove`. To require the same revision, pass
`--etag "$quoted_etag"` when saving. Desktop and iOS ask for confirmation
when a removal would delete recorded reviews. Omitted custom rules stay in place.
To manage both, use a
`pod.apply/1` manifest with `pod-ctl apply -f profile.json --dry-run`.
Review the target and changes, including any `reviews_to_remove` for deleted
or redefined gates. Preserve the file and use the preview's top-level
`etag` including the quotation marks in its value. Run
`pod-ctl apply -f profile.json --etag "$quoted_etag"` so that any intervening
change, including another recorded review, stops the write. A profile
may coexist with the other manifest resources. Use an explicit empty
`custom_rules` object to remove all custom rules. Files with a `.yaml` or
`.yml` extension require PyYAML. Use ordinary JSON-compatible values,
unique keys, no aliases and no secrets in labels.

```json
{
  "schema": "pod.apply/1",
  "compliance": {
    "frameworks": ["eu_ai_act", "gdpr", "iso_27001", "iso_42001", "iso_9001", "iso_14001", "soc2"],
    "custom_rules": {
      "min_log_retention_days": 120,
      "retention_clause": "Operations policy §7",
      "require_eu_residency": true,
      "require_ai_marking": true,
      "require_local_stt": true,
      "require_tool_write_approval": true,
      "require_atomic_budget": true,
      "require_immutable_digests": true,
      "require_offboarding_sla_ms": 3600000,
      "attestations": [{"id": "supplier_review", "clause": "Supplier policy §3"}]
    }
  }
}
```

Thresholds are positive integers. The offboarding threshold is an upper
bound and retention is a lower bound. A custom `false` cannot turn off a
built-in check. Each review ID is unique within custom rules and uses one
to 64 lowercase ASCII letters, digits, underscores or hyphens. Labels and
owners contain up to 200 UTF-8 bytes with no control characters or outer
whitespace. Removing a review or changing its clause invalidates the old
record. A review remains separate from a technical result, even if both
refer to the same clause.

## Pack coverage

- `eu_ai_act` checks evidence of machine-readable marking and prompts for
  literacy measures, disclosures, notice timing and accessibility. Review
  whether the conditional biometric or emotion-recognition notice applies. Assess the provider or deployer
  role, content type, exceptions, dates and individual use case. See
  [Regulation (EU) 2024/1689, Articles 4 and 50](https://eur-lex.europa.eu/eli/reg/2024/1689/oj/eng)
  and [the amendments in Regulation (EU) 2026/1744](https://eur-lex.europa.eu/eli/reg/2026/1744/oj/eng/pdf).
- `gdpr` calls for review of the DPIA, processor chain, transfers and
  retention schedule. It checks access, routing, credential handling and
  audit integrity. The EU residency requirement is a separate organization
  choice. See [Regulation (EU) 2016/679, Articles 5, 28, 32, 35 and 44](https://eur-lex.europa.eu/eli/reg/2016/679/oj/eng).
- `iso_27001` associates identity, configuration, approvals and logging
  checks with 2022 Annex A controls and requests a Statement of Applicability
  review under 6.1.3(d). The organization supplies any numeric log minimum.
- `iso_42001` links governance of AI use, operational integrity and event
  logs to A.9.2, A.6.2.6 and A.6.2.8 and requests an impact assessment
  review under 6.1.4.
- `iso_9001` and `iso_14001` include integrity checks for published skills
  and templates as a narrow example of document control under 7.5.3. They request
  a quality management review (9.3) and an environmental aspects review
  (6.1.2), respectively.
- `soc2` checks access, monitoring and change controls mapped to CC6,
  CC7 and CC8, plus a recorded access review.

The service reads the current database in one transaction for each request.
Checks include active ownership, configured identity endpoints and issuer,
outstanding access after offboarding, pending Host stops, invitation
issuers, routing defaults and group overrides, raw-model exceptions,
classification and effective local transcription, Host transport,
MCP tool approvals, connector write approval and transport, budgets,
accepted desk ownership and enabled shared
skills. Shared artifact templates are compared with the last audited
publication digest. An unexplained missing template fails this check.
A missing digest or broken audit chain leaves an existing template
unverified. Personal skills, individual artifact instances,
subscription choices and draft text stay private. The credential scan compares
current gateway credentials to member-visible configuration. It cannot
detect arbitrary historical exposure. Only applicable checks produce rows.
A routing label cannot establish actual residency. A matching skill hash
cannot establish an immutable deployment. A hard cap cannot establish atomic
reservation across the whole deployment. The local coverage check counts
active members without an individual or group hard cap. The Org gateway
and live voice paths [reserve before provider dispatch](usage.md). A
collector must verify coverage of all service instances and external
dispatchers separately. The checks do not inspect users' conversations.

## Read, change and recheck

Use the Org service directly. `GET /v1/org/compliance/posture` returns
`schema`, `org_id`, `as_of_ms`, `revision`, `etag`, `available_frameworks`,
`profile`, `org_policy`, `collector`, `audit_chain`, `scope` and `diagnostics`.
For policy editors, `org_policy.require_local_stt` is the stored organization
flag even if no check applies. The corresponding diagnostic evaluates effective
enforcement, which also accounts for the organization's data classification.
The posture excludes policy text and lists of blocked domains and tools. Each row
includes `setting_key`, `control_type`, `evidence_source`, `current_value`, `required_value`,
`status`, `severity`, `framework_ids`, `clauses`, `violated_frameworks`,
`remediation_hint` and `remediation_action`. The framework IDs identify
packs. `clauses` lists all applicable references. Only measured failures
populate `violated_frameworks`. A warning can reflect missing evidence or a pending review.
`non_compliant` denotes a failed technical condition.
`attestation_required` denotes a missing or expired organizational record.
A current attestation includes the responsible owner, review and expiry
dates, recording administrator and recording time.

Send the quoted ETag unchanged as `If-Match` on every write. Missing or
stale revisions return 428 or 412. Reload before trying again. This token
tracks configuration. Time, collector updates and audit traffic can change
the returned evidence independently. A current signed-in device is required
for reads and writes. Host, runner and ordinary member credentials cannot
administer profiles.

- `PUT /v1/org/compliance/frameworks` takes the manifest's `compliance`
  object. Unknown names, duplicate packs and invalid rules are rejected.
- `POST /v1/org/compliance/attestations` takes `setting_key`, `owner`,
  `reviewed_at_ms` and `expires_at_ms`. Use the exact key in the readback,
  including the `attestations.custom.` prefix for custom reviews.
  The review must have occurred already and expiry must be in the future.
  Only record a review after the responsible owner supplies evidence.
- `POST /v1/org/compliance/remediate` takes the exact offered body,
  for example `{"setting_key":"routing.allow_raw_models"}`. The server
  checks authorization and applicability under the writer lock and verifies
  the result before committing the change and audit entry. Unavailable
  actions return 409. Never substitute a guessed endpoint.

```sh
scripts/pod-ctl compliance attest attestations.custom.supplier_review \
  --etag "$quoted_etag" --owner "$review_owner" --reviewed-at-ms "$reviewed_ms" --expires-at-ms "$expires_ms"
```

A saved preview binds the organization, configuration revision, exact
actions and displayed values. The CLI stops before writing if they have
changed, including a change in monthly spend. A bare `--apply` authorizes
all actions available at execution time. Use `--setting-key KEY` to limit a
preview or application to one setting. Pass `--etag "$quoted_etag"` with
that key to require the same configuration. Bulk application with an
explicit revision requires a saved preview because the available actions
can change without a configuration write. The CLI can enable managed routing when a secure
gateway and default tier exist and there are no individual grants,
turn off unrestricted model selection,
require local transcription (also blocks remote speech synthesis and
live voice), enforce unexhausted monthly caps and expand
approval coverage on explicit HTTP tool allowlists. It can also turn
on a shared connector's write-approval switch. That change preserves
member consent and the connector's declared read-only tools. Review those
declarations separately. A pending sign-in or live approval blocks the
automatic change. These choices can
interrupt service or require additional approvals. Without reliable
read-only metadata all allowed tools are treated as potentially writable.
An empty allowlist permits arbitrary tools and requires manual curation.
No automatic action chooses a budget amount, changes infrastructure,
overwrites a credential, grants an attestation or removes a user's
exception. A null action leaves the next step in `remediation_hint`.
CLI changes are individually verified. A later failure can leave earlier
successful operations in place.

## Infrastructure observations

For facts outside the Org database, configure the Org service with
`POD_ORG_COMPLIANCE_EVIDENCE_FILE` and
`POD_ORG_COMPLIANCE_COLLECTOR_KEY`. A trusted operator-controlled collector
reads effective deployment configuration or measurements and atomically
replaces a local regular JSON file of at most 64 KiB. The public key is
the base64 encoding of the collector's 32 raw Ed25519 public key bytes.
The private signing key stays with the collector. A profile author cannot
supply observations through the API.

The file is an envelope with a `payload` object and base64 `signature`.
The payload requires `schema` equal to `pod.infrastructure/1`, `org_id`,
`observed_at_ms` and `expires_at_ms`. Optional observations are the minimum
effective `log_retention_days`, worst measured end-to-end
`offboarding_sla_ms` and booleans `eu_residency`, `ai_marking`,
`immutable_digests` and `atomic_budget`. Omit unmeasured properties. Use
integer milliseconds since the Unix epoch. Set expiry to the collection
policy's freshness boundary. The service verifies the signature, target
and observation window on every read. Missing, expired, malformed or
untrusted measurements leave affected controls unverified. Verification
establishes provenance and freshness, subject to the collector's scope.

## Retain and verify evidence

```sh
scripts/pod-ctl compliance audit --format json > report.json
scripts/pod-ctl compliance audit --format html > report.html
scripts/pod-ctl compliance verify -f report.json --public-key "$trusted_org_key"
```

`GET /v1/org/compliance/audit` returns `algorithm`, `public_key`,
`signing_key_id`, `signature` and the signed posture in `payload`.
Both evidence formats use Ed25519 over the payload alone. Serialize its
JSON as compact UTF-8 with object keys sorted recursively, array order
preserved, no optional whitespace and no ASCII escaping of Unicode.
The CLI uses OpenSSL 3 to verify before export. Set `POD_ORG_SIGNING_KEY`
to the independently trusted base64 public key to pin the signer.
Without a pin, export checks internal consistency only. Offline verification
requires a trusted key. The HTML embeds the signed JSON. Its surrounding
presentation is unsigned. Keep reports private and compare audit heads to
previously retained copies.
