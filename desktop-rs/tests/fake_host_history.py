"""What the artifacts of the fake Host were before: their revisions, one of
them brought back, and a new version under the ID that is there (feature
artifact_history). Off until /__control/artifact-history turns it on: a Host
from before says nothing of it."""
import copy
import json

# The kinds that have a life of their own keep no history.
WITHOUT = ("decision", "question", "plan", "widget", "browser_handoff")
# What stands at the top of a recording's row besides the public fields.
OF_AUDIO = ("author", "chapters", "chapter_sections", "transcript", "poster_url")


def refusal(status, code, message, current=None):
    body = {"error": message, "code": code}
    if current is not None:
        body["current_revision"] = current
    return status, body


class Histories:
    """Everything each artifact was, the oldest first."""

    def __init__(self, fields, form):
        self.fields = tuple(fields) + OF_AUDIO
        # What a form asks, for one whose row does not say it.
        self.form = form
        self.on = False
        self.kept = {}
        # The Host has the row of these and not what they held: (id, number).
        self.lost = set()
        # What others can read of it too; see fake_host_sharing.py.
        self.shares = None

    def keeps(self, artifact):
        return self.on and bool(artifact.get("artifact_id")) and artifact.get("type", "decision") not in WITHOUT

    def held(self, artifact):
        """What it holds now, wherever a fixture has put it."""
        if artifact.get("type") == "render_spec":
            return copy.deepcopy(artifact.get("render_payload") or self.form)
        if isinstance(artifact.get("payload"), dict):
            return copy.deepcopy(artifact["payload"])
        return {name: copy.deepcopy(artifact[name]) for name in self.fields if name in artifact}

    def of(self, artifact):
        known = self.kept.setdefault(artifact["artifact_id"], [])
        if not known:
            known.append(self.made(artifact, 1, artifact.get("made_by", "agent:Rachel"), artifact.get("created_at", 0)))
        return known

    def made(self, artifact, number, author, at, restored_from=None):
        held = self.held(artifact)
        return {"revision": number, "version": str(held.get("version", "")), "version_label": artifact.get("version_label") or None,
                "title": artifact.get("title", ""), "summary": artifact.get("summary", ""), "created_at": at, "author": author,
                "restored_from": restored_from, "size": len(json.dumps(held)), "type": artifact["type"], "payload": held}

    def shown(self, artifact):
        """What the row of an artifact says of its history."""
        if not self.keeps(artifact):
            return {}
        now = self.of(artifact)[-1]
        label = {"version_label": now["version_label"]} if now["version_label"] else {}
        return {"history_revision": now["revision"], **label}

    # ---- the routes

    def read(self, artifact, query):
        if not self.keeps(artifact):
            return 200, {"revisions": [], "current_revision": 0, "has_more": False}
        known = self.of(artifact)
        if "revision" in query:
            number = int(query["revision"])
            found = next((row for row in known if row["revision"] == number), None)
            if found is None:
                return refusal(404, "revision_not_found", "the artifact has no such revision")
            if (artifact["artifact_id"], number) in self.lost:
                return refusal(410, "revision_not_kept", "this Host does not have it any more")
            return 200, {"revision": {**self.shares.listed(artifact, found), "artifact_id": artifact["artifact_id"]}}
        limit, offset = min(int(query.get("limit", "50")), 100), int(query.get("offset", "0"))
        rows = [{name: value for name, value in self.shares.listed(artifact, row).items() if name != "payload"} for row in reversed(known)]
        return 200, {"revisions": rows[offset:offset + limit], "current_revision": known[-1]["revision"], "has_more": len(rows) > offset + limit}

    def refused(self, artifact, body):
        if not self.keeps(artifact):
            return refusal(409, "not_restorable", "this kind keeps no history")
        now = self.of(artifact)[-1]["revision"]
        if body.get("expected_revision", now) != now:
            return refusal(409, "revision_conflict", "it was changed since", now)
        return None

    def restore(self, artifact, body, author, at):
        why = self.refused(artifact, body)
        if why:
            return why
        number = body.get("revision")
        if not isinstance(number, int) or number < 1:
            return 400, {"error": "revision must be a number"}
        found = next((row for row in self.of(artifact) if row["revision"] == number), None)
        if found is None:
            return refusal(404, "revision_not_found", "the artifact has no such revision")
        if (artifact["artifact_id"], number) in self.lost:
            return refusal(410, "revision_not_kept", "this Host does not have it any more")
        if self.shares.keeps_from_others(artifact, number):
            return refusal(409, "revision_local_only", f"Revision {number} is only on this computer: end the sharing first.")
        whole = {name: found[name] for name in ("title", "summary", "version_label")}
        return self.write(artifact, {**whole, "payload": copy.deepcopy(found["payload"])}, author, at, restored_from=number)

    def publish(self, artifact, body, author, at):
        return self.refused(artifact, body) or self.write(artifact, body, author, at)

    def write(self, artifact, change, author, at, restored_from=None, more=None):
        known = self.of(artifact)
        before = known[-1]
        for name in ("title", "summary", "version_label"):
            if name in change:
                artifact[name] = change[name] or ""
        held = change.get("payload", change.get("payload_patch"))
        if held is not None:
            if "version_label" not in change:
                artifact["version_label"] = ""
            if restored_from and artifact["type"] == "native_ui":
                # The counter of its live changes only ever goes up.
                held = {**held, "revision": before["payload"]["revision"] + 1}
            if artifact["type"] == "render_spec":
                artifact["render_payload"] = held if restored_from else {**self.held(artifact), **held}
            if isinstance(artifact.get("payload"), dict):
                artifact["payload"] = held if restored_from else {**artifact["payload"], **held}
            if artifact["type"] == "native_ui":
                # Its row says at the top what it holds.
                artifact.update(artifact.get("payload") or {})
            for name in self.fields if restored_from else ():
                artifact.pop(name, None)
            artifact.update({name: value for name, value in held.items() if name in self.fields})
        now = {**self.made(artifact, before["revision"] + 1, author, at, restored_from), **(more or {})}
        said = ("title", "summary", "version_label", "payload")
        changed = any(now[name] != before[name] for name in said)
        if changed:
            known.append(now)
            artifact["updated_at"] = at
        return 200, {"artifact": {"artifact_id": artifact["artifact_id"]}, "changed": changed, "current_revision": known[-1]["revision"]}
