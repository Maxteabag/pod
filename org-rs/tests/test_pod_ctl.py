"""End-to-end command tests with the real local binaries and throwaway TLS."""
import base64
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import secrets
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
CLI = ROOT / "scripts/pod-ctl"


class Proxy(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def handle_api(self):
        backend = HTTPConnection("127.0.0.1", self.server.backend, timeout=10)
        try:
            headers = {k: v for k, v in self.headers.items() if k.lower() in ("authorization", "content-type", "if-match")}
            backend.request(self.command, self.path, self.rfile.read(int(self.headers.get("Content-Length", 0))), headers)
            response = backend.getresponse()
            data = response.read()
            if self.command != "GET":
                self.server.writes += 1
            elif self.server.hide_groups and self.server.writes and self.path == "/v1/groups":
                obj = json.loads(data)
                obj["groups"] = []
                data = json.dumps(obj).encode()
            self.send_response(response.status)
            if response.getheader("ETag"):
                self.send_header("ETag", response.getheader("ETag"))
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        finally:
            backend.close()

    do_GET = do_PUT = do_PATCH = do_POST = handle_api


class CommandTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.file = self.root / "desired.json"
        self.env = {"PATH": str(ROOT / "desktop-rs/target/debug") + ":" + os.environ["PATH"]}

    def ctl(self, *args, ok=True):
        cmd = subprocess.run([CLI, *args, "--json"], env=self.env, capture_output=True, text=True, timeout=30)
        if "POD_ORG_TOKEN" in self.env:
            self.assertNotIn(self.env["POD_ORG_TOKEN"], cmd.stdout + cmd.stderr)
        self.assertNotIn("pod://org-join", cmd.stdout + cmd.stderr)
        self.assertEqual(cmd.returncode, 0 if ok else 1, cmd.stdout + cmd.stderr)
        return json.loads(cmd.stdout)


class Guide(CommandTest):
    def test_offline_catalog_matches_server(self):
        catalog = json.loads((ROOT / "org-rs/crates/org-server/src/usage/compliance/guidance.json").read_text())
        report = self.ctl("compliance", "guide")
        self.assertTrue(report["offline"])
        self.assertEqual(len(report["frameworks"]), 8)
        for pack in report["frameworks"]:
            expected = {key: meta for key, meta in catalog.items() if pack["id"] in meta["references"]}
            self.assertTrue(expected)
            self.assertEqual(set(expected), {r["setting_key"] for r in pack["controls"]})
            for row in pack["controls"]:
                ref = expected[row["setting_key"]]
                self.assertEqual(row["clauses"], [ref["references"][pack["id"]]])
                for field in ("where_to_change", "target_tab", "action_steps", "example_risk", "example_compliant"):
                    self.assertEqual(row[field], ref[field])

    def test_guide_filter_without_credentials(self):
        args = ("compliance", "guide", "--framework", "eu_ai_act")
        self.assertEqual([g["id"] for g in self.ctl(*args)["frameworks"]], ["eu_ai_act"])
        text = subprocess.check_output([CLI, *args], env=self.env, text=True)
        self.assertIn("Without it:", text)
        self.assertIn("AI literacy", text)
        self.assertNotIn("GDPR", text)


class Control(CommandTest):
    def setUp(self):
        super().setUp()
        cert, key = self.root / "server.crt", self.root / "server.key"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                        "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
                        "-keyout", key, "-out", cert], check=True, capture_output=True)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        self.proxy = HTTPServer(("127.0.0.1", 0), Proxy)
        self.addCleanup(self.proxy.server_close)
        self.proxy.socket = tls.wrap_socket(self.proxy.socket, server_side=True)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            self.proxy.backend = sock.getsockname()[1]
        bootstrap = secrets.token_hex(32)
        self.env.update(SSL_CERT_FILE=str(cert), POD_ORG_URL=f"https://127.0.0.1:{self.proxy.server_port}")
        self.collector = self.root / "collector.json"
        self.collector_key = self.root / "collector.key"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", self.collector_key],
                       check=True, capture_output=True)
        der = subprocess.run(["openssl", "pkey", "-in", self.collector_key, "-pubout", "-outform", "der"],
                             check=True, capture_output=True).stdout
        self.env.update(POD_ORG_COMPLIANCE_EVIDENCE_FILE=str(self.collector),
                        POD_ORG_COMPLIANCE_COLLECTOR_KEY=base64.b64encode(der[-32:]).decode())
        self.marker = "fixture-secret-" + secrets.token_hex(8)
        token_path = self.root / "gateway-token"
        token_path.write_text(self.marker)
        token_path.chmod(0o600)
        self.env["POD_ORG_GATEWAY"] = json.dumps({"stt": {"base_url": "https://example.org",
                                                    "token_file": str(token_path), "usd": 10, "nok": 100}})
        host = subprocess.Popen([ROOT / "org-rs/target/debug/pod-org-host", "serve", "--data", self.root,
                                 "--listen", f"127.0.0.1:{self.proxy.backend}"],
                                env=dict(self.env, POD_ORG_BOOTSTRAP_TOKEN=bootstrap), stdout=subprocess.DEVNULL)
        self.addCleanup(host.wait, 10)
        self.addCleanup(host.terminate)
        deadline = time.monotonic() + 30
        while host.poll() is None:
            try:
                with socket.create_connection(("127.0.0.1", self.proxy.backend), timeout=1):
                    break
            except OSError:
                if time.monotonic() >= deadline:
                    self.fail("disposable Org did not start listening")
                time.sleep(0.05)
        else:
            self.fail(f"disposable Org exited with {host.returncode} before bootstrap")
        owner = self.api("auth/bootstrap", dict(bootstrap_token=bootstrap, device_name="test",
                         email="owner@example.invalid", display_name="Owner"))
        self.env["POD_ORG_TOKEN"] = owner["access_token"]
        self.owner = owner["user"]["id"]
        service = HTTPConnection("127.0.0.1", self.proxy.backend, timeout=10)
        try:
            service.request("GET", "/healthz")
            self.env["POD_ORG_SIGNING_KEY"] = json.loads(service.getresponse().read())["public_key"]
        finally:
            service.close()
        self.proxy.hide_groups = False
        self.proxy.writes = 0
        thread = threading.Thread(target=self.proxy.serve_forever, args=(0.05,))
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.proxy.shutdown)

    def api(self, path, body, token=None):
        client = HTTPConnection("127.0.0.1", self.proxy.backend, timeout=10)
        try:
            headers = {"Content-Type": "application/json"}
            if token:
                headers["Authorization"] = "Bearer " + token
            client.request("POST", "/v1/" + path, json.dumps(body), headers)
            response = client.getresponse()
            self.assertIn(response.status, (200, 201))
            return json.loads(response.read())
        finally:
            client.close()

    def test_apply_and_feedback(self):
        invite = self.api("invites", dict(email="member@example.invalid", display_name="Member"), self.env["POD_ORG_TOKEN"])
        member = self.api("auth/join", dict(code=invite["code"], device_name="test"))
        doc = {"schema": "pod.apply/1", "groups": [{"slug": "pilot", "name": "Pilot"}],
               "members": [{"id": member["user"]["id"], "role": "group_admin"}],
               "invites": [{"email": "second@example.invalid", "display_name": "Second", "groups": ["pilot"]}],
               "tiers": {"managed_mode": True, "gateway_url": "https://org.example.org",
                         "profiles": [{"id": "europe", "label": "Europe", "default": True}]},
               "budgets": [{"group_slug": "pilot", "monthly_usd": 5.125001, "enforcement": "soft"}],
               "skills": [{"scope": "org", "version": "1", "name": "starter", "content": "# Example"}],
               "mcps": [{"id": "sample", "scope": "org", "name": "Example", "auth_mode": "none",
                         "url": "https://mcp.example.org/mcp", "allowed_tools": ["search"]}]}
        self.file.write_text(json.dumps(doc))
        args = ("apply", "-f", self.file, "--invite-dir", self.root)
        preview = self.ctl(*args, "--dry-run")
        self.assertEqual(self.proxy.writes, 0)
        self.assertEqual(len(preview["operations"]), 7)
        applied = self.ctl(*args)
        self.assertEqual(self.proxy.writes, 7)
        self.assertTrue(all(op["verified"] for op in applied["operations"]))
        self.assertEqual(len(list(self.root.glob("inv_*"))), 1)
        self.assertEqual(self.ctl(*args)["revision"], applied["revision"])
        self.assertEqual(self.proxy.writes, 7)
        self.file.write_text(json.dumps(dict(doc, etag=preview["etag"])))
        self.assertEqual(self.ctl(*args, ok=False)["error"], "stale_etag")
        self.assertTrue(self.ctl("compliance-snapshot")["audit_chain"]["ok"])
        device = self.api("auth/device/start", {"host_name": "test"})
        self.api("auth/device/approve", {"user_code": device["user_code"]}, self.env["POD_ORG_TOKEN"])
        token = self.api("auth/device/poll", {"device_code": device["device_code"]})["host_token"]
        self.api("usage/events", dict(event_id="e1", user_id=self.owner, service="llm", input_units=10,
                 output_units=1, cached_units=0, cost_usd=0.110001, cost_nok=1.252501), token)
        self.assertEqual(self.ctl("feedback-events")["events"][0]["event_id"], "e1")
        feedback = ("value-feedback", "--event-id", "e1", "--minutes-saved", "90")
        self.assertFalse(self.ctl(*feedback)["duplicate"])
        self.assertTrue(self.ctl(*feedback)["duplicate"])
        row, = self.ctl("roi")["rows"]
        self.assertEqual((row["cost_usd"], row["cost_nok"], row["hours_saved"]), (0.110001, 1.252501, 1.5))

    def test_invalid_late_resource_does_not_leave_an_earlier_write(self):
        self.file.write_text('{"schema":"pod.apply/1","groups":[{"slug":"a","name":"First"}],'
                             '"budgets":[{"group_slug":"a","monthly_usd":1.00000000000000000001,'
                             '"enforcement":"hard"}]}')
        error = self.ctl("apply", "-f", self.file, ok=False)
        self.assertEqual(error["error"], "invalid_budget")
        self.assertEqual(self.proxy.writes, 0)

    def test_failed_readback_stops_plan(self):
        self.proxy.hide_groups = True
        self.file.write_text(json.dumps({"schema": "pod.apply/1", "groups": [
            {"slug": "a", "name": "First"}, {"slug": "b", "name": "Second"}]}))
        self.assertEqual(self.ctl("apply", "-f", self.file, ok=False)["error"], "readback_mismatch")
        self.assertEqual(self.proxy.writes, 1)

    def test_compliance_checklist(self):
        self.ctl("compliance", "frameworks", "set", "gdpr,eu_ai_act")
        writes = self.proxy.writes
        args = ("compliance", "checklist", "--framework", "gdpr", "--only-flagged")
        report = self.ctl(*args)
        self.assertEqual([p["id"] for p in report["frameworks"]], ["gdpr"])
        group = report["frameworks"][0]
        self.assertGreater(group["passing"], 0)
        self.assertEqual(group["flagged"], len(group["controls"]))
        for control in group["controls"]:
            self.assertIn("gdpr", control["framework_ids"])
            self.assertNotEqual(control["status"], "compliant")
            self.assertTrue(control["example_risk"])
        text = subprocess.check_output([CLI, *args], env=self.env, text=True)
        self.assertIn("[SIGN-OFF DUE]", text)
        self.assertNotIn("[PASS]", text)
        self.assertNotIn("AI literacy", text)
        self.assertIn("Where:", text)
        for flag in ("--text", "--human"):
            full = subprocess.check_output([CLI, "compliance", "status", flag], env=self.env, text=True)
            self.assertIn("[PASS]", full)
            self.assertIn("AI literacy", full)
        self.assertEqual(self.proxy.writes, writes)

    def test_compliance_reconciliation_signed_evidence_and_fixes(self):
        self.file = self.root / "profile.yml"
        self.file.write_text("""schema: pod.apply/1
compliance:
  frameworks: [gdpr, iso_27001]
  custom_rules:
    min_log_retention_days: 180
    retention_clause: "Schedule §8"
    require_atomic_budget: true
    attestations:
    - id: review
      clause: "Change <review>"
budgets:
- user_id: """ + self.owner + """
  monthly_usd: 5.125001
  enforcement: soft
""")
        preview = self.ctl("apply", "-f", self.file, "--dry-run")
        self.assertEqual(self.proxy.writes, 0)
        self.assertEqual([r["kind"] for r in preview["operations"]], ["compliance", "budgets"])
        plan = self.ctl("apply", "-f", self.file)
        self.assertEqual(self.proxy.writes, 2)
        self.assertEqual(self.ctl("apply", "-f", self.file)["revision"], plan["revision"])
        self.assertEqual(self.proxy.writes, 2)
        selected = self.ctl("compliance", "frameworks", "set", "eu_ai_act,gdpr,iso_27001,iso_42001")
        self.assertEqual(selected["profile"]["custom_rules"]["min_log_retention_days"], 180)
        self.assertEqual(self.ctl("compliance", "status")["etag"], selected["etag"])
        key = "budgets.user." + self.owner + ".enforcement"
        before = self.proxy.writes
        checklist = subprocess.check_output([CLI, "compliance", "checklist", "--framework", "custom"],
                                            env=self.env, text=True)
        self.assertIn(f"pod-ctl compliance apply-fixes --setting-key {key} --apply", checklist)
        dry = self.ctl("compliance", "apply-fixes", "--dry-run")
        self.assertEqual(self.proxy.writes, before)
        self.assertEqual([r["setting_key"] for r in dry["operations"]], [key])
        command = ("compliance", "apply-fixes", "--apply")
        self.assertEqual(self.ctl(*command, "--etag", "wrong", ok=False)["error"], "stale_revision")
        self.assertEqual(self.ctl(*command, "--setting-key", "", ok=False)["error"], "no_fix")
        self.assertEqual(self.proxy.writes, before)
        done = self.ctl(*command, "--setting-key", key, "--etag", dry["etag"])
        self.assertTrue(done["operations"][0]["verified"])
        self.assertNotIn(key, done["outstanding"])
        self.assertIn("budgets.atomic", done["outstanding"])
        self.assertIn("attestations.custom.review", done["outstanding"])
        self.assertEqual(self.ctl("compliance", "apply-fixes", "--apply")["operations"], [])
        self.assertEqual(self.proxy.writes, before + 1)
        now = int(time.time() * 1000)
        review = ("compliance", "attest", "attestations.custom.review", "--owner", "Org <owner>",
                  "--reviewed-at-ms", str(now), "--expires-at-ms", str(now + 3600000))
        before = self.proxy.writes
        self.assertEqual(self.ctl(*review, "--etag", dry["etag"], ok=False)["error"], "stale_revision")
        self.assertEqual(self.proxy.writes, before)
        signed = self.ctl(*review, "--etag", done["etag"])
        self.assertEqual(next(d["status"] for d in signed["diagnostics"]
                              if d["setting_key"] == "attestations.custom.review"), "compliant")
        evidence = self.ctl("compliance", "audit", "--format", "json")
        self.assertEqual(evidence["payload"]["etag"], signed["etag"])
        snapshot = self.root / "report.json"
        snapshot.write_text(json.dumps(evidence))
        verify = ("compliance", "verify", "-f", snapshot)
        wrong = self.env["POD_ORG_COMPLIANCE_COLLECTOR_KEY"]
        self.assertEqual(self.ctl(*verify, "--public-key", wrong, ok=False)["error"], "invalid_evidence")
        self.assertTrue(self.ctl(*verify)["signature_verified"])
        evidence["payload"]["profile"]["frameworks"] = []
        snapshot.write_text(json.dumps(evidence))
        self.assertEqual(self.ctl(*verify, ok=False)["error"], "invalid_signature")
        report = subprocess.run([CLI, "compliance", "audit", "--format", "html"],
                                env=self.env, capture_output=True, check=True, text=True).stdout
        self.assertIn("Signed JSON evidence", report)
        self.assertIn("&lt;review&gt;", report)
        self.assertNotIn("<owner>", report)
        self.assertNotIn(self.env["POD_ORG_TOKEN"], report)

    def test_framework_and_manifest_previews_show_only_invalidated_reviews(self):
        config = {"schema": "pod.apply/1", "compliance": {"frameworks": ["gdpr", "iso_27001"],
                  "custom_rules": {"attestations": [{"id": "review", "clause": "Schedule 8"}]}}}
        self.file.write_text(json.dumps(config))
        self.ctl("apply", "-f", self.file)
        now = int(time.time() * 1000)
        for review in ("attestations.custom.review", "attestations.dpia", "attestations.soa"):
            self.ctl("compliance", "attest", review, "--owner", "Private owner", "--reviewed-at-ms",
                     str(now), "--expires-at-ms", str(now + 3600000))
        writes = self.proxy.writes
        command = ("compliance", "frameworks", "set", "iso_27001")
        preview = self.ctl(*command, "--dry-run")
        self.assertEqual(preview["reviews_to_remove"], ["attestations.dpia"])
        self.assertNotIn("Private owner", json.dumps(preview))
        config["compliance"]["custom_rules"]["attestations"][0]["clause"] = "Schedule 9"
        self.file.write_text(json.dumps(config))
        plan = self.ctl("apply", "-f", self.file, "--dry-run")
        self.assertEqual(plan["operations"][0]["reviews_to_remove"], ["attestations.custom.review"])
        self.assertNotIn("Private owner", json.dumps(plan))
        self.assertEqual(self.ctl(*command, "--etag", "old", ok=False)["error"], "stale_revision")
        self.assertEqual(self.proxy.writes, writes)
        updated = self.ctl(*command, "--etag", preview["etag"])
        self.assertEqual(self.proxy.writes, writes + 1)
        self.assertEqual(self.ctl("apply", "-f", self.file, "--etag", plan["etag"], ok=False)["error"], "stale_etag")
        self.assertEqual(self.proxy.writes, writes + 1)
        self.assertEqual({row["setting_key"] for row in updated["diagnostics"]
                          if row["control_type"] == "organizational" and row["current_value"] is not None},
                         {"attestations.soa", "attestations.custom.review"})
        applied = self.ctl("apply", "-f", self.file, "--etag", updated["etag"])
        self.assertEqual(applied["operations"][0]["reviews_to_remove"], ["attestations.custom.review"])
        self.assertEqual(self.proxy.writes, writes + 2)

    def test_saved_plan_rejects_newly_available_fixes_without_writing(self):
        config = {"schema": "pod.apply/1", "compliance": {"frameworks": ["iso_27001"]},
                  "mcps": [{"id": "tools", "name": "Gateway", "scope": "org",
                            "url": "https://tool.example.org", "auth_mode": "none",
                            "allowed_tools": ["write"]}]}
        self.file.write_text(json.dumps(config))
        self.ctl("apply", "-f", self.file)
        before = self.proxy.writes
        token = self.root / "gateway-token"
        token.chmod(0o644)
        cmd = ("compliance", "apply-fixes")
        hidden = self.ctl(*cmd, "--dry-run")
        self.assertEqual(hidden["operations"], [])
        saved = self.root / "preview.json"
        saved.write_text(json.dumps(hidden))
        token.chmod(0o600)
        current = self.ctl(*cmd, "--dry-run")
        self.assertEqual(len(current["operations"]), 1)
        self.assertEqual(hidden["etag"], current["etag"])
        self.assertEqual(self.ctl(*cmd, "--apply", "--plan", saved, ok=False)["error"], "stale_plan")
        self.assertEqual(self.ctl(*cmd, "--apply", "--etag", hidden["etag"], ok=False)["error"],
                         "bulk_revision_requires_plan")
        self.assertEqual(self.proxy.writes, before)
        saved.write_text(json.dumps(current))
        self.assertTrue(self.ctl(*cmd, "--apply", "--plan", saved)["operations"][0]["verified"])
        self.assertEqual(self.ctl(*cmd, "--apply", "--plan", saved, ok=False)["error"], "stale_plan")
        self.assertEqual(self.proxy.writes, before + 1)

    def test_public_configuration_credential_matches_are_never_exported(self):
        config = {"schema": "pod.apply/1", "compliance": {"frameworks": ["iso_27001"],
                  "custom_rules": {"require_atomic_budget": True}},
                  "groups": [{"slug": self.marker, "name": "Group"}, {"slug": "safe", "name": "Safe"}],
                  "budgets": [{"group_slug": slug, "monthly_usd": 1, "enforcement": "soft"}
                              for slug in (self.marker, "safe")],
                  "mcps": [{"id": self.marker, "name": "Gateway", "scope": "org",
                            "url": "https://tool.example.org", "auth_mode": "none",
                            "allowed_tools": ["send"], "requires_approval_tools": [self.marker]}]}
        self.file.write_text(json.dumps(config))
        self.ctl("apply", "-f", self.file)
        self.api("managed-hosts", {"id": self.marker, "host_name": "host",
                                  "host_url": "https://fixture.invalid"}, self.env["POD_ORG_TOKEN"])
        self.assertNotIn(self.marker, json.dumps(self.ctl("compliance-snapshot")))
        for op in ("status", "audit"):
            report = self.ctl("compliance", op)
            self.assertNotIn(self.marker, json.dumps(report))
            data = report.get("payload", report)
            self.assertEqual(data["credential_scan"]["matches"], 3)
            groups = [d for d in data["diagnostics"] if d["setting_key"].startswith("budgets.group.")]
            self.assertEqual(len(groups), 2)
            self.assertEqual([d["current_value"]["group_slug"] for d in groups if d["remediation_action"]],
                             ["safe"])
            hidden = [d for d in data["diagnostics"] if d["setting_key"].startswith("redacted.")]
            self.assertGreaterEqual(len(hidden), 2)
            self.assertTrue(all(d["remediation_action"] is None for d in hidden))
        report = subprocess.run([CLI, "compliance", "audit", "--format", "html"],
                                env=self.env, capture_output=True, check=True, text=True)
        self.assertNotIn(self.marker, report.stdout + report.stderr)

    def test_signed_collector_changes_are_evaluated_on_every_read(self):
        self.file.write_text(json.dumps({"schema": "pod.apply/1", "compliance": {
            "frameworks": ["eu_ai_act"], "custom_rules": {
                "min_log_retention_days": 180, "require_eu_residency": True,
                "require_offboarding_sla_ms": 1000, "require_immutable_digests": True}}}))
        result = self.ctl("apply", "-f", self.file)
        now = int(time.time() * 1000)
        payload = {"schema": "pod.infrastructure/1", "org_id": result["org_id"],
                   "observed_at_ms": now, "expires_at_ms": now + 3600000,
                   "log_retention_days": 30, "eu_residency": False, "ai_marking": True,
                   "immutable_digests": True, "offboarding_sla_ms": 1001}

        def sign():
            raw = self.root / "data"
            raw.write_text(json.dumps(payload, sort_keys=True, separators=(",", ":")))
            sig = subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", self.collector_key,
                                  "-in", raw], check=True, capture_output=True).stdout
            self.collector.write_text(json.dumps({"payload": payload, "signature": base64.b64encode(sig).decode()}))

        def checks():
            status = self.ctl("compliance", "status")
            self.assertEqual(status["etag"], result["etag"])
            return {d["setting_key"]: d["status"] for d in status["diagnostics"]}

        retention = "infrastructure.log_retention_days"
        self.assertEqual(checks()[retention], "warning")
        sign()
        observed = checks()
        self.assertEqual(observed[retention], "non_compliant")
        self.assertEqual(observed["members.offboarding_sla_ms"], "non_compliant")
        self.assertEqual(observed["infrastructure.eu_residency"], "non_compliant")
        self.assertEqual(observed["infrastructure.ai_marking"], "compliant")
        payload.update(log_retention_days=180, offboarding_sla_ms=1000, eu_residency=True)
        sign()
        observed = checks()
        self.assertEqual(observed[retention], "compliant")
        self.assertEqual(observed["members.offboarding_sla_ms"], "compliant")
        self.assertEqual(observed["infrastructure.eu_residency"], "compliant")
        self.collector.write_text(self.collector.read_text().replace('"log_retention_days": 180', '"log_retention_days": 181'))
        self.assertEqual(checks()[retention], "warning")
        payload.update(org_id="different")
        sign()
        self.assertEqual(checks()[retention], "warning")

    def test_compliance_bad_profiles_do_not_write(self):
        for rules in ({"require_ai_marking": "true"}, {"min_log_retention_days": True},
                      {"attestations": [{"id": "bad.id", "clause": "Review"}]},
                      {"require_unknown": True}, {"min_log_retention_days": 2**63}):
            self.file.write_text(json.dumps({"schema": "pod.apply/1", "compliance": {
                "frameworks": ["gdpr"], "custom_rules": rules}}))
            self.ctl("apply", "-f", self.file, ok=False)
        self.file = self.root / "profile.yaml"
        self.file.write_text("schema: pod.apply/1\ncompliance:\n  frameworks: [gdpr]\n  frameworks: []\n")
        self.assertEqual(self.ctl("apply", "-f", self.file, ok=False)["error"], "duplicate_field")
        self.file.write_text("schema: pod.apply/1\ncompliance: &a [*a]\n")
        self.assertEqual(self.ctl("apply", "-f", self.file, ok=False)["error"], "yaml_alias")
        self.assertEqual(self.proxy.writes, 0)


class OfflineSettings(CommandTest):
    def test_portable_preferences(self):
        settings = self.root / "settings.json"
        settings.write_text('{"connection/token":"local-only"}')
        schema = self.ctl("settings-schema")
        key = next(k for k, v in schema["properties"].items() if v.get("type") == "boolean")
        desired = {"clarpSettingsVersion": 1, key: True}
        self.file.write_text(json.dumps(desired))
        args = ("settings-import", "--settings", settings, "-f", self.file)
        self.assertTrue(self.ctl(*args, "--dry-run")["changed"])
        self.assertNotIn(key, json.loads(settings.read_text()))
        self.assertTrue(self.ctl(*args)["verified"])
        self.assertFalse(self.ctl(*args)["changed"])
        self.assertEqual(self.ctl("settings-export", "--settings", settings), desired)
        self.file.write_text('{"clarpSettingsVersion":1,"credentials/command":"bad"}')
        self.ctl(*args, ok=False)
        self.assertEqual(json.loads(settings.read_text())["connection/token"], "local-only")


if __name__ == "__main__":
    unittest.main()
