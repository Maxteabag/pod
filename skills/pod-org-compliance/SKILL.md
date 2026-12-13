---
name: pod-org-compliance
description: Inspect Pod Organization framework selections, live control findings, review records and signed evidence with pod-ctl.
---

# Organization control checks

Use the checkout's `scripts/pod-ctl` with the HTTPS origin in `POD_ORG_URL`
and a signed-in owner or administrator's device access token in
`POD_ORG_TOKEN`. Keep credentials out of arguments, logs and reports.
The Org server must support `GET /v1/org/compliance/posture` with schema
`pod.compliance/1`. This is independent of the personal Host contract.
Desktop and iOS builds with the Organization compliance panel use the same
server. On older clients use the CLI. An older Org server's
`compliance-snapshot` has narrower coverage and cannot select profiles.

With a CLI that lists `guide` and `checklist` under `pod-ctl compliance --help`,
use `pod-ctl compliance guide --framework iso_27001` offline for possible checks
and examples. For current findings use
`pod-ctl compliance checklist --framework gdpr --only-flagged` or
`pod-ctl compliance status --human`. Both new commands accept `--json`.
The guide includes conditional controls. Confirm live applicability and fix
availability from posture. Desktop builds with framework filters open the
checklist by clicking the framework name. The checkbox changes selection.

1. Read `pod-ctl compliance status --json`. Check the organization ID,
   selected frameworks, observation time and each control's evidence.
   For an editor, `org_policy.require_local_stt` is the stored Org choice.
   Classification can impose local transcription even when this flag is off.
2. For an authorized selection use
   `pod-ctl compliance frameworks set eu_ai_act,gdpr,iso_27001,iso_42001`.
   This replaces the framework list and keeps the custom rules. Disabling
   a framework deletes its recorded reviews. Preview with `--dry-run`,
   inspect `reviews_to_remove` and pass the preview's quoted `--etag` on save. For an
   organization manifest preview `pod-ctl apply -f desired.json --dry-run`.
   Keep the file unchanged and use `pod-ctl apply -f desired.json --etag "$quoted_etag"`
   with the preview's top-level ETag. See `org-rs/docs/compliance.md` for the JSON/YAML schema.
3. Save and inspect `pod-ctl compliance apply-fixes --dry-run > preview.json`.
   For approved changes use `pod-ctl compliance apply-fixes --apply --plan preview.json`.
   The CLI rejects changed previews before writing. It can change routing,
   tool and connector write approvals and service
   availability. Recheck outstanding findings. A stale revision requires
   a fresh preview. Never invent an owner, approval, date or infrastructure
   observation to clear a warning.
4. Use `pod-ctl compliance audit --format json` or `--format html` for a
   signed snapshot. Protect reports as administrative data. Verify JSON
   against the independently trusted Org public key with
   `POD_ORG_SIGNING_KEY` and `pod-ctl compliance verify -f report.json`.

Describe the checked settings, unresolved warnings, expired reviews and
scope. A technical pass or an administrator's record of a review cannot
establish legal compliance or certification.
