#!/usr/bin/env python3
"""Run the e2e-feature desktop against isolated loopback Host and organization fixtures.

From desktop-rs on the build machine:
    python3 slint-app/tests/org_console.py target/org-check 640x520
    python3 slint-app/tests/org_console.py target/org-wide 1280x800 settled
    python3 slint-app/tests/org_console.py target/org-legacy 640x520 legacy
    python3 slint-app/tests/org_console.py target/org-retry 640x520 reload-failure
    python3 slint-app/tests/org_console.py target/org-competing 640x520 competing
    python3 slint-app/tests/org_console.py target/org-partial 640x520 competing-outage
    python3 slint-app/tests/org_console.py target/org-device 640x520 stale-offboard
    python3 slint-app/tests/org_console.py target/org-disable 640x520 stale-disable
    python3 slint-app/tests/org_console.py target/org-other 640x520 stale-other
"""
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread
import time


STALE_RECEIPTS = {"stale-offboard": "sky@example.test", "stale-disable": "SkY@EXAMPLE.test",
                  "stale-other": "lead@example.test"}


def person(key, role):
    return dict(id=key, display_name=key.title(), email=f"{key}@example.test",
                role=role, active=True, groups=["design", "research"], created_at=1,
                managed_host_id="h-" + key, managed_host_name="Blue")


class Fixture:
    def __init__(self, scratch, mode):
        self.scratch = scratch
        self.mode = mode
        self.cap_group = "design" if mode == "legacy" else "upcoming"
        self.revision = 5
        self.users = {name: person(name, role) for name, role in [
            ("owner", "org_owner"), ("admin", "org_admin"), ("sky", "member"),
            ("guest", "external_guest"), ("lead", "group_admin")]}
        self.users["guest"].update(active=False, managed_host_name=None, managed_host_id=None)
        self.invites = [
            dict(id=status, email=f"{status}@example.test", display_name=status.title(),
                 role="member", groups=[], expires_at=1, status=status)
            for status in ("expired", "accepted", "revoked")]
        self.budgets = {"sky": dict(user_id="sky", group_slug=None, enforcement="soft",
                                    monthly_usd=10, spent_usd=2, exceeded=False)}
        if mode == "legacy":
            # The legacy editor hardens an existing soft cap. Other modes
            # exercise a directory group that has no initial cap or spend.
            self.budgets["design"] = dict(user_id=None, group_slug="design", enforcement="soft",
                                          monthly_usd=8, spent_usd=2, exceeded=False)
        self.calls = Counter()
        self.errors = []
        self.writes = []
        self.ended = []
        self.after_offboard = []
        self.after_invite = []
        self.groups_before_budgets = 0
        self.compliance_revision = 1
        self.policy = dict(rules=[dict(id="mail", text="Ask first", enforcement="approval_required")],
                           denied_tools=["shell"], denied_domains=[], data_classification="internal",
                           require_local_stt=True)
        self.read_revisions = []

    def wait_for(self, marker):
        end = time.monotonic() + 20
        while not (self.scratch / marker).exists():
            assert time.monotonic() < end, marker
            time.sleep(.02)

    @staticmethod
    def control(key, current, required, passed, clause, hint, offer=True):
        return dict(setting_key=key, control_type="technical", current_value=current, required_value=required,
                    status="compliant" if passed else "non_compliant", severity="info" if passed else "high",
                    framework_ids=["custom"], clauses=[clause], violated_frameworks=[] if passed else [clause],
                    remediation_hint=hint,
                    remediation_action=dict(method="POST", path="/v1/org/compliance/remediate",
                                            body=dict(setting_key=key)) if offer and not passed else None)

    def budget_findings(self):
        for row in self.budgets.values():
            target = "group.g1" if row["group_slug"] else "user.sky"
            value = dict(enforcement=row["enforcement"], group_slug=row["group_slug"],
                         monthly_usd_micros=int(row["monthly_usd"] * 1_000_000),
                         spent_usd_micros=int(row["spent_usd"] * 1_000_000), exhausted=row["exceeded"])
            yield self.control(f"budgets.{target}.enforcement", value, {"enforcement": "hard"},
                               row["enforcement"] == "hard", "custom.require_atomic_budget",
                               "Review the monthly spending limit.", offer=not row["exceeded"])

    def compliance(self, verb, path, body, revision):
        base = "/v1/org/compliance/"
        step = self.compliance_revision
        if verb == "GET":
            assert path == base + "posture" and revision is None
            if (self.scratch / "deny-inline").exists():
                if self.mode == "reload-failure":
                    self.wait_for("hosts-visible")
                self.calls["inline-denied"] += 1
                return 401, {}
            if self.mode == "reload-failure" and step == 5 and not self.calls["failed-posture"]:
                self.calls["failed-posture"] += 1
                return 503, {}
            if not (self.scratch / "extended").exists():
                self.read_revisions.append(step)
            fixed = step >= 3
            reviewed = step >= 4
            # Change the offer after the warning rendered and before the
            # confirmation. One mode withdraws permission for the entire fix.
            revised = (self.scratch / "new-offer").exists()
            withdrawn = revised and self.mode == "legacy" and not (self.scratch / "reviewed").exists()
            hint = ("Check the gateway and the newly updated routing grants." if revised else
                    "Check the gateway before enabling managed routing.")
            return 200, dict(
                org_id="team", as_of_ms=1735689600000, etag=f'"revision:{step}"',
                org_policy=dict(require_local_stt=step >= 5),
                profile=dict(frameworks=["gdpr"] if step == 1 else ["eu_ai_act", "gdpr"],
                             custom_rules=dict(require_atomic_budget=True, require_eu_residency=True,
                                               require_offboarding_sla_ms=60000,
                                               require_tool_write_approval=True, require_local_stt=True)),
                diagnostics=[
                    dict(setting_key="routing.managed_mode", status="compliant" if fixed else "non_compliant",
                         control_type="technical", current_value=fixed, required_value=True,
                         framework_ids=["gdpr", "gdpr"], violated_frameworks=[] if fixed else ["GDPR Art. 5/28/44"],
                         clauses=["GDPR Art. 5/28/44"] * 2, severity="info" if fixed else "high",
                         where_to_change="Model Routing -> Model Routing Policy", target_tab="routing",
                         action_steps="Review direct grants, set an HTTPS gateway and one default tier, then turn Managed mode on. Use Fix when offered.",
                         example_risk="A payroll analyst sends customer records to a personal model.",
                         example_compliant="The default payroll route uses the approved EU AI Gateway.",
                         remediation_hint=hint,
                         remediation_action=None if fixed or withdrawn else dict(
                             method="POST", path=base + "remediate", body=dict(setting_key="routing.managed_mode"))),
                    dict(setting_key="infrastructure.eu_residency", status="warning",
                         control_type="technical", current_value=None, required_value=True,
                         violated_frameworks=[], framework_ids=["custom"], clauses=["custom.require_eu_residency"], severity="medium",
                         remediation_action=None,
                         where_to_change="Deployment Collector / Infrastructure",
                         action_steps="Move storage and processing to approved EU regions and restrict egress accordingly. Refresh signed collector evidence.",
                         example_risk="Payroll backups leave the approved region.",
                         example_compliant="Processing and backups stay in approved EU regions.",
                         remediation_hint="Verify storage and processing locations."),
                    dict(setting_key="members.offboarding_sla_ms", status="warning", control_type="technical",
                         current_value=None, required_value=60000, severity="medium", framework_ids=["custom"],
                         violated_frameworks=[], clauses=["custom.require_offboarding_sla_ms"],
                         remediation_action=None, remediation_hint="Measure the time to revoke access."),
                    self.control("budgets.members_without_hard_reservation", 2, 0, False,
                                 "custom.require_atomic_budget", "Check budget reservations.", offer=False),
                    *self.budget_findings(),
                    self.control("mcps.api.v2.requires_approval_tools",
                                 dict(unrestricted=False, allowed_count=2, missing_approvals=int(step < 6)),
                                 "explicit allowlist with approval for every allowed tool", step >= 6,
                                 "custom.require_tool_write_approval", "Check allowed tools."),
                    self.control("policies.require_local_stt", step >= 5, True, step >= 5,
                                 "custom.require_local_stt", "Review local transcription."),
                    dict(setting_key="attestations.access_review", status="compliant" if reviewed else "attestation_required",
                         control_type="organizational",
                         current_value=dict(owner="Lee", reviewed_at_ms=1735689600000,
                                            expires_at_ms=4102444800000) if reviewed else None,
                         required_value="current owner review", framework_ids=["gdpr"], violated_frameworks=[], clauses=["GDPR Art. 32"],
                         severity="info" if reviewed else "medium",
                         where_to_change="Org Settings -> Compliance -> Organizational Attestations",
                         target_tab="compliance",
                         action_steps="Reconcile active privileges with approved job roles and resolve exceptions. Choose Attest and record the owner, review date and future expiry.",
                         example_risk="A transferred employee retains payroll access.",
                         example_compliant="The reviewer confirms payroll access was removed.",
                         remediation_hint="Record the completed access review.",
                         remediation_action=None)])
        assert revision == f'"revision:{step}"'
        assert (verb, path, body) == {
            1: ("PUT", base + "frameworks", dict(frameworks=["eu_ai_act", "gdpr"])),
            2: ("POST", base + "remediate", dict(setting_key="routing.managed_mode")),
            3: ("POST", base + "attestations", dict(setting_key="attestations.access_review", owner="Lee",
                                                   reviewed_at_ms=1735689600000, expires_at_ms=4102444800000)),
            4: ("POST", base + "remediate", dict(setting_key="policies.require_local_stt")),
            5: ("POST", base + "remediate", dict(setting_key="mcps.api.v2.requires_approval_tools")),
        }[step]
        assert self.read_revisions[-1] == step
        self.compliance_revision += 1
        return 200, dict(ok=True, org_id="team", etag=f'"revision:{self.compliance_revision}"')

    def revocation(self, offboard):
        for invite in self.invites:
            if invite["status"] == "pending" and invite["email"].lower() == self.users["sky"]["email"]:
                invite["status"] = "revoked"
        if self.mode == "legacy":
            return {"ignored": True} if offboard else dict(user=self.users["sky"])
        return dict(ok=True, user=self.users["sky"], counts=dict(devices=1, tokens=2, hosts=1),
                    pending_stops=0 if self.mode in ("settled", "competing", "competing-outage") else 1)

    def respond(self, verb, path, token, body, if_match):
        assert path.startswith("/team/")
        path = path.removeprefix("/team")
        if (verb, path) == ("GET", "/v1/events"):
            # This organization has no news stream, which the desktop must cope with.
            return 404, {}
        if (verb, path) == ("GET", "/v1/peers/self/card"):
            # Nor profiles or direct messages. When it is asked is not counted.
            return 200, dict(org_id="team", protocol_version="1", capabilities=["org_rooms"])
        if (verb, path) == ("DELETE", "/v1/devices/fixture"):
            self.ended.append(token)
            return 200, dict(ok=True)
        if self.mode in STALE_RECEIPTS and self.calls["POST", "/v1/invites"] and not path.startswith("/v1/org/compliance/"):
            self.after_invite.append((verb, path))
        if self.calls["POST", "/v1/users/sky/offboard"] and not path.startswith("/v1/org/compliance/"):
            self.after_offboard.append((verb, path))
        self.calls[verb, path] += 1
        if (verb, path) == ("GET", "/healthz"):
            assert token is None
            return 200, dict(ok=True, org_id="team", org_name="Example team")
        if (verb, path) == ("POST", "/v1/auth/join"):
            assert token is None
            key = body["code"]
            return 200, dict(access_token="test-" + key, device_id="fixture", user=self.users[key])
        assert token and token.startswith("Bearer test-")
        key = token.removeprefix("Bearer test-")
        if (verb, path) == ("POST", "/v1/me/host"):
            assert body == {} and key == "owner" and self.calls[verb, path] == 1
            (self.scratch / "preparing").touch()
            return 503, {"error": "host_preparing"}
        if path == "/v1/me":
            if (self.scratch / "demote").exists() and key == "admin":
                self.users[key]["role"] = "member"
            return 200, self.users[key]
        assert self.users[key]["role"] in ("org_owner", "org_admin")
        if verb != "GET":
            self.writes.append((verb, path, key, body))
        if path.startswith("/v1/org/compliance/"):
            return self.compliance(verb, path, body, if_match)
        if verb == "GET" and path == "/v1/policies/org":
            return 200, dict(policy_revision=6, policy=self.policy)
        if verb == "PUT" and path == "/v1/policies/org":
            assert (self.scratch / "extended").exists() and if_match == '"revision:6"'
            added = dict(id="added", text="Added", enforcement="deny")
            assert body == dict(self.policy, denied_domains=["example.test"], rules=self.policy["rules"] + [added]), body
            (self.scratch / "policy-saving").touch()
            self.wait_for("release-policy")
            self.compliance_revision = 7
            return 200, {"ok": True, "policy_revision": 7, "policy": body}
        if verb == "PUT" and path == "/v1/groups/design/routing":
            assert (self.scratch / "extended").exists() and if_match == '"revision:7"'
            self.wait_for("release-group")
            self.compliance_revision = 8
            return 200, {"profiles": [dict(id="group-only", label="Group", default=True)]}
        if verb == "GET" and path == "/v1/routing/org":
            if self.mode == "legacy" and self.calls[verb, path] == 1:
                (self.scratch / "waiting-routing").touch()
                self.wait_for("release-routing")
                (self.scratch / "sent-routing").touch()
                return 200, {"managed_mode": False, "gateway_url": "https://old.example.test"}
            return 200, {"managed_mode": self.compliance_revision >= 3,
                         "profiles": [dict(id="org-only", label="Organization", default=True)]}
        if verb == "GET" and path == "/v1/managed-hosts":
            if (self.scratch / "deny-direct").exists():
                return 403, {}
            return 200, {"hosts": [dict(id="registry", host_name="Private", host_url="https://private.test")]}
        if verb == "GET" and path == "/v1/mcp/servers":
            fixed = self.compliance_revision >= 6
            return 200, dict(servers=[dict(id=key, name=key.title(), transport="streamable_http",
                                           allowed_tools=["search", "publish"],
                                           requires_approval_tools=["search", "publish"] if fixed and key == "api.v2" else ["search"],
                                           scope="org", policy="approved") for key in ["api.v2", "other"]])
        if verb == "GET" and path in ("/v1/approvals", "/v1/skills", "/v1/bundle"):
            return 200, {}
        if verb == "GET" and path == "/v1/rooms":
            # For the room picker of an invitation.
            return 200, dict(rooms=[dict(room_id="plans", name="Plans", kind="group")])
        if path == "/v1/users" and verb == "GET":
            if self.mode in STALE_RECEIPTS and not self.users["sky"]["active"]:
                return 503, {}
            return 200, dict(users=list(self.users.values()))
        if path == "/v1/invites" and verb == "GET":
            if self.mode in STALE_RECEIPTS and self.calls["POST", "/v1/invites"]:
                return 503, {}
            if self.calls[verb, path] == 1:
                return 503, {}
            if self.mode == "reload-failure" and len(self.after_offboard) == 2:
                # Keep the automatic read pending until the desktop checks its
                # receipt and the disappearance of the old directory controls.
                (self.scratch / "reloading").touch()
                end = time.monotonic() + 15
                while not (self.scratch / "checked-reload").exists():
                    assert time.monotonic() < end
                    time.sleep(.02)
                return 503, {}
            if (self.scratch / "hold").exists() and key == "owner":
                (self.scratch / "hold").unlink()
                (self.scratch / "waiting").touch()
                end = time.monotonic() + 30
                while not (self.scratch / "release").exists():
                    assert time.monotonic() < end
                    time.sleep(.02)
                return 200, dict(invites=[dict(self.invites[0], id="stale")])
            if (self.scratch / "deny").exists():
                return 403, {}
            return 200, dict(invites=self.invites)
        if path == "/v1/invites" and verb == "POST":
            assert body == dict(email=STALE_RECEIPTS.get(self.mode, "new@example.test"), display_name="New",
                                role="group_admin", groups=["design", "research"])
            assert self.calls[verb, path] == 1
            self.invites.append(dict(body, id="fresh", status="pending", expires_at=4102444800000))
            return 201, dict(invite_id="fresh", code="once+&", join_url="clarp://org-join?url=old&code=old")
        if path == "/v1/invites/fresh" and verb == "DELETE":
            self.invites[-1]["status"] = "revoked"
            return 204, None
        if path == "/v1/users/sky" and verb == "PATCH":
            assert body in ({"role": "group_admin"}, {"active": False}, {"active": True})
            self.users["sky"].update(body)
            if body == {"active": False}:
                return 200, self.revocation(False)
            # A previous Host retirement can still be pending on reactivation.
            return 200, dict(user=self.users["sky"], pending_stops=1)
        if path == "/v1/users/sky/offboard" and verb == "POST":
            assert body == {} and self.users["sky"]["active"]
            self.users["sky"].update(active=False, managed_host_id=None, managed_host_name=None)
            # Both lists must be read again, even when the response carries the member.
            self.invites.append(dict(id="withdrawn", email="sky@example.test", display_name="Sky",
                                     role="member", groups=[], expires_at=1, status="revoked"))
            return 200, self.revocation(True)
        if path == "/v1/groups" and verb == "GET":
            if (self.scratch / "deny").exists():
                return 403, {}
            if self.mode == "legacy":
                return 405, {}
            if self.mode == "competing-outage" and self.calls["PUT", "/v1/usage/budgets"] == 2:
                (self.scratch / "conflict-reload").touch()
                end = time.monotonic() + 15
                while not (self.scratch / "reselected").exists():
                    assert time.monotonic() < end
                    time.sleep(.02)
                return 503, {}
            if self.mode == "reload-failure" and not (self.scratch / "retried-groups").exists():
                return 503, {}
            # This group has no members, spend or existing cap. Its name is not its slug.
            groups = [dict(slug="design", name="Design"), dict(slug="research", name="Research"),
                      dict(slug="upcoming", name="Future projects")]
            if self.calls["PUT", "/v1/usage/budgets"]:
                groups.insert(0, dict(slug="alpha", name="New project"))
            return 200, dict(org_id="team", revision=self.revision, groups=groups)
        if path == "/v1/usage/summary?window=30d" and verb == "GET":
            if (self.scratch / "deny").exists():
                return 503, {}
            return 200, dict(rows=[
                dict(user_id="sky", group_slug="design" if i else None,
                     input_units=20, output_units=8, cached_units=3, service=service,
                     cost_usd=0.25, cost_nok=2.5)
                for i, service in enumerate(("llm", "live_voice", "tts", "stt"))])
        if path == "/v1/usage/budgets":
            if verb == "GET":
                # The revision is read before the budgets it guards, every time.
                read, self.groups_before_budgets = self.groups_before_budgets, self.calls["GET", "/v1/groups"]
                assert self.groups_before_budgets > read
                return 200, dict(budgets=list(self.budgets.values()))
            assert verb == "PUT"
            expected = None if self.mode == "legacy" else f'"team-{self.revision}"'
            assert if_match == expected, (if_match, expected)
            if self.mode in ("competing", "competing-outage") and body.get("group_slug"):
                assert body == dict(group_slug="upcoming", monthly_usd=12, enforcement="soft")
                # Another admin has set a hard block since the editor opened.
                self.budgets["upcoming"] = dict(user_id=None, group_slug="upcoming", spent_usd=0,
                                                monthly_usd=0, enforcement="hard", exceeded=True)
                self.revision += 1
                return 412, {"error": "stale_revision"}
            assert body in [dict(group_slug=self.cap_group, monthly_usd=0, enforcement="hard"),
                            dict(user_id="sky", monthly_usd=3.5, enforcement="soft")]
            self.revision += 1
            target = body.get("user_id") or body["group_slug"]
            spent = 0 if target == "upcoming" else 2
            row = dict(user_id=None, group_slug=None, spent_usd=spent, exceeded=body["monthly_usd"] <= spent)
            row.update(body)
            self.budgets[target] = row
            return 200, dict(budget=row)
        raise AssertionError((verb, path))

    def verify(self):
        assert not self.errors, self.errors
        assert self.calls["POST", "/v1/invites"] == 1
        if self.mode in STALE_RECEIPTS:
            disable = self.mode == "stale-disable"
            action = ("PATCH", "/v1/users/sky") if disable else ("POST", "/v1/users/sky/offboard")
            assert self.after_invite == [("GET", "/v1/users"), ("GET", "/v1/invites"),
                                         action, ("GET", "/v1/users")]
            assert len(self.writes) == 2 and all(w[2] == "owner" for w in self.writes)
            assert self.writes[-1][3] == ({"active": False} if disable else {})
            fresh = next(i for i in self.invites if i["id"] == "fresh")
            assert fresh["status"] == ("pending" if self.mode == "stale-other" else "revoked")
            print("ok  stale invitation list, one confirmed action and failed directory reload")
            return
        if self.mode in ("competing", "competing-outage"):
            assert self.calls["PUT", "/v1/usage/budgets"] == 2
            # One for the group pickers, and one before each of three looks at the budgets.
            assert self.calls["GET", "/v1/groups"] == 4
            assert self.budgets["upcoming"]["enforcement"] == "hard"
            assert self.budgets["upcoming"]["monthly_usd"] == 0
            print("ok  concurrent hard zero retained without a replayed write")
            return
        assert self.calls["POST", "/v1/me/host"] == 1
        assert self.ended == ["Bearer test-owner"], ("signing out ends the computer's sign-in too", self.ended)
        assert self.calls["DELETE", "/v1/invites/fresh"] == 1
        assert self.calls["PUT", "/v1/usage/budgets"] == 2
        assert [body for verb, path, _, body in self.writes
                if (verb, path) == ("PATCH", "/v1/users/sky")] == [
                    {"role": "group_admin"}, {"active": False}, {"active": True}]
        assert self.calls["POST", "/v1/users/sky/offboard"] == 1
        directory = [("GET", "/v1/users"), ("GET", "/v1/invites")]
        assert self.after_offboard[:2] == directory
        if self.mode == "reload-failure":
            # Trying again also asks for the group names that did not arrive.
            again = [call for call in self.after_offboard[2:] if call in directory]
            assert again[:2] == directory
        assert self.read_revisions[-6:] == [1, 2, 3, 4, 5, 6], self.read_revisions
        assert self.calls["GET", "/v1/org/compliance/posture"] > 6
        assert self.calls["inline-denied"] == int(self.mode in ("legacy", "reload-failure"))
        assert self.calls["failed-posture"] == int(self.mode == "reload-failure")
        assert self.calls["GET", "/v1/mcp/servers"] == 2
        extended = (self.scratch / "extended").exists()
        assert self.calls["GET", "/v1/routing/org"] == 1 + int(self.mode == "legacy") + 2 * int(extended)
        if extended:
            assert self.calls["PUT", "/v1/policies/org"] == self.calls["PUT", "/v1/groups/design/routing"] == 1
            assert self.calls["GET", "/v1/managed-hosts"] == 2 and self.compliance_revision == 8
        assert self.calls["POST", "/v1/org/compliance/remediate"] == 3
        assert len(self.writes) == 13 + 2 * int(extended) and all(w[2] == "owner" for w in self.writes)
        assert not self.users["sky"]["active"] and self.users["sky"]["role"] == "group_admin"
        assert self.budgets["sky"]["monthly_usd"] == 3.5
        # One for the pickers when each of the three administrators signs in and when the page is opened
        # again, and one before each look at the budgets. While the names are missing, every visit to the
        # members asks for them again.
        expected_reads = {"legacy": 5, "settled": 8, "reload-failure": 12}.get(self.mode, 7 + int(extended))
        reads = self.calls["GET", "/v1/groups"]
        assert reads == expected_reads, (reads, expected_reads)
        assert self.budgets[self.cap_group]["monthly_usd"] == 0
        assert (self.scratch / "released").is_file()
        print("ok  authenticated mutations, no duplicate invite or unintended writes")


class Handler(BaseHTTPRequestHandler):
    def request_fixture(self):
        fixture = self.server.fixture
        try:
            data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            body = json.loads(data) if data else None
            code, result = fixture.respond(self.command, self.path, self.headers.get("Authorization"),
                                           body, self.headers.get("If-Match"))
        except Exception as exc:
            fixture.errors.append((self.command, self.path, repr(exc)))
            code, result = 500, {}
        payload = json.dumps(result).encode() if result is not None else b""
        delayed = bool(result and result.get("invites") and result["invites"][0]["id"] == "stale")
        try:
            self.send_response(code)
            if code == 200 and self.path == "/team/v1/groups":
                self.send_header("ETag", f'"team-{result["revision"]}"')
            if code == 200 and self.command == "GET" and self.path == "/team/v1/policies/org":
                self.send_header("ETag", f'"revision:{fixture.compliance_revision}"')
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        except (BrokenPipeError, ConnectionResetError):
            if not delayed and not self.path.endswith("/compliance/posture"):
                raise
        finally:
            if delayed:
                (fixture.scratch / "released").touch()

    do_GET = do_PATCH = do_DELETE = do_PUT = do_POST = request_fixture


def run(scratch, out, size, mode):
    assert mode in ("pending", "settled", "legacy", "reload-failure", "competing", "competing-outage") or mode in STALE_RECEIPTS
    (scratch / mode).touch()
    if mode in STALE_RECEIPTS:
        (scratch / "device-email").write_text(STALE_RECEIPTS[mode])
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server.fixture = Fixture(scratch, mode)
        worker = Thread(target=server.serve_forever)
        worker.start()
        try:
            wrapper = scratch / "checked"
            theme = os.environ.get("ORG_CHECK_THEME", "studio-dark")
            assert theme in ("studio-light", "studio-dark")
            wrapper.write_text(
                '#!/bin/sh\n"$@" --theme ' + theme + '\nrc=$?\necho "$rc" > "$CLARP_ORG_CONTROL/exit"\nexit "$rc"\n'
            )
            wrapper.chmod(0o700)
            env = dict(CLARP_CHECK_WRAP=str(wrapper), PATH="/usr/local/bin:/usr/bin:/bin", HOME=str(scratch), LANG="C.UTF-8",
                       CLARP_TEST_ORG=f"http://127.0.0.1:{server.server_port}/team",
                       CLARP_ORG_CONTROL=str(scratch), CLARP_HEADLESS_SIZE=size, CLARP_LANGUAGE="en")
            result = subprocess.run(["bash", "slint-app/tests/check.sh", "org-console", str(out)], env=env)
            status = (scratch / "exit").read_text().strip()
            print("desktop exit", status)
            assert result.returncode == 0 and status == "0", (result.returncode, status, server.fixture.errors)
            server.fixture.verify()
        finally:
            server.shutdown()
            worker.join()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        run(Path(root), Path(sys.argv[1]).resolve(), sys.argv[2],
            sys.argv[3] if len(sys.argv) > 3 else "pending")
