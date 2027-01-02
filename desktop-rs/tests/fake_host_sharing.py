"""What a computer does about the artifacts that it shares with an organization
(feature org_artifact_refs). All of it goes through the organization's own
server, so the two always tell the same, and what cannot get through is done by
itself later. Off until /__control/artifact-sharing turns it on: a Host from
before says nothing of it."""
import base64
import json
import threading
import time
from urllib.request import Request, urlopen

# The kinds that ask their owner something, and those only their own computer
# can draw.
KEPT = ("decision", "question", "plan", "widget", "browser_handoff", "render_spec", "native_ui")
# Those that are a text. What the others are is in their fields.
TEXTS = ("document", "research", "html_form")
NOTHING = {"count": 0, "kinds": []}


class Said(Exception):
    """An organization route refuses: a code, and words for a terminal."""

    def __init__(self, status, code, message="", fields=None):
        self.status = status
        self.body = {**(fields or {}), "error": code, "message": message}


class Shares:
    """Everything that is shared from here: what `org_sync` says of each."""

    def __init__(self, histories, file, lock, announce):
        self.histories, self.file, self.lock, self.announce = histories, file, lock, announce
        self.on = False
        # It can be told that an agent has an app ask (client_control_by_agent).
        self.hears_agents = False
        # The rows of GET /orgs.
        self.orgs = []
        self.links = {}
        # Who is to read what is not there yet.
        self.wishes = {}
        self.taken_out = NOTHING
        self.chosen = {}
        self.waiting = None

    def shown(self, artifact):
        if not self.on:
            return {}
        link = self.links.get(artifact.get("artifact_id"))
        return {"can_share": artifact.get("type", "decision") not in KEPT, "org_sync": link}

    # ---- the organization's server

    def org(self, org_id):
        found = next((org for org in self.orgs if org["org_id"] == org_id), None)
        if found is None:
            raise Said(404, "org_not_joined", "This Host does not work for that organization.")
        return found

    def ask(self, org_id, method, path, body=None, data=None, kind=""):
        """As the member this computer belongs to."""
        ask = {"method": method, "path": path, "body": body, "content_type": kind}
        if data is not None:
            ask["data"] = base64.b64encode(data).decode()
        url = self.org(org_id)["url"].rstrip("/") + "/__control/request"
        with urlopen(Request(url, json.dumps(ask).encode(), {"Content-Type": "application/json"}), timeout=10) as answer:
            said = json.load(answer)
        if not said["status"]:
            raise Said(502, "org_unreachable", "The organization's server does not answer.")
        if said["status"] >= 400:
            fields = {name: value for name, value in said["body"].items() if name not in ("error", "message")}
            raise Said(said["status"], said["body"].get("error", ""), said["body"].get("message", ""), fields)
        return said["body"]

    def outgoing(self, org_id, artifact):
        """What is sent of it. Its files go there first, and have their names there."""
        held, text = self.histories.held(artifact), artifact["type"] in TEXTS
        sent = {"artifact_kind": artifact["type"], "title": artifact.get("title", ""), "summary": artifact.get("summary", ""),
                "version_label": artifact.get("version_label") or None, "media_id": None,
                "content": held.pop("content", "") if text else artifact.get("title", ""),
                "content_type": "text/html" if artifact["type"] == "html_form" else "text/markdown"}
        sent_before = {}

        def named(value):
            if isinstance(value, dict):
                return {name: named(inner) for name, inner in value.items()}
            if isinstance(value, list):
                return [named(inner) for inner in value]
            if not isinstance(value, str) or not value.startswith("/media/"):
                return value
            if value not in sent_before:
                data, kind = self.file(value)
                sent_before[value] = self.ask(org_id, "POST", "/v1/media", data=data, kind=kind)["media_id"]
            return "/v1/media/" + sent_before[value]

        sent["payload"] = named(held)
        if isinstance(held.get("url"), str) and held["url"] in sent_before:
            sent.update(media_id=sent_before[held["url"]], content_type=held.get("mime_type", "application/octet-stream"))
        return sent

    # ---- what waits, and is done by itself

    def settle(self, artifact):
        """Does what is still to be done about one. Whether something was sent."""
        artifact_id = artifact["artifact_id"]
        link = self.links[artifact_id]
        try:
            return self.settled(artifact, link)
        except Said as why:
            if why.status != 502:
                raise
            link["failed"] = why.body["error"]
            self.later()
            raise

    def settled(self, artifact, link):
        artifact_id, org_id = artifact["artifact_id"], link["org_id"]
        there = f"/v1/artifacts/{link['org_artifact_id']}"
        now = self.histories.of(artifact)[-1]
        if link["state"] == "stopping":
            if link["org_artifact_id"]:
                readers = self.ask(org_id, "GET", there + "/sharing")
                self.ask(org_id, "PUT", there + "/sharing", {"scope": "private", "scope_role": "view", "members": [],
                                                             "expected_sharing_revision": readers["sharing_revision"]})
                self.ask(org_id, "DELETE", there)
            else:
                # It could have got there without an answer, so that is asked first.
                self.ask(org_id, "GET", "/v1/artifacts")
            self.forget(artifact_id)
            return False
        if link["state"] != "sending":
            return False
        by = now["author"].partition(":")[2] or None
        if link["org_artifact_id"]:
            sent = {**self.outgoing(org_id, artifact), "updated_by_agent": by, "expected_revision": link["revision"], "on_conflict": "merge"}
            try:
                made = self.ask(org_id, "PUT", there, sent)
            except Said as why:
                if why.body["error"] != "revision_conflict":
                    raise
                link.update(state="conflict", conflict={"org_revision": why.body["current_revision"], "places": why.body.get("conflicts", ["content"])})
                link.pop("failed", None)
                return False
        else:
            # Nobody is named: it is for everybody there.
            wish = self.wishes.get(artifact_id) or {"scope": "org"}
            made = self.ask(org_id, "POST", "/v1/artifacts", {**self.outgoing(org_id, artifact), **wish, "updated_by_agent": by, "source_agent": by})
            self.wishes.pop(artifact_id, None)
            link.update(org_artifact_id=made["artifact_id"], sharing_revision=made["sharing"]["sharing_revision"])
        if made.get("merged_from") or made.get("replaced_revision"):
            # Somebody was faster, and what the two came to is a version of its own here.
            self.take(artifact, link, made)
        else:
            # What others never had of it says so; see `listed`.
            now.update(org_revision=made["revision"], there=link["org_artifact_id"])
        link.update(state="live", revision=made["revision"], last_pushed_revision=made["revision"], taken_out=self.taken_out)
        for name in ("pending", "failed"):
            link.pop(name, None)
        return True

    def forget(self, artifact_id):
        self.links.pop(artifact_id, None)
        self.wishes.pop(artifact_id, None)

    def later(self):
        if self.waiting is None or not self.waiting.is_alive():
            self.waiting = threading.Thread(target=self.try_on, daemon=True)
            self.waiting.start()

    def try_on(self):
        while True:
            time.sleep(0.05)
            done = []
            with self.lock:
                waiting = [artifact_id for artifact_id, link in self.links.items() if link.get("failed") and link["state"] in ("sending", "stopping")]
                for artifact_id in waiting:
                    try:
                        self.settle(self.named(artifact_id))
                        done.append(artifact_id)
                    except Said:
                        pass
                if len(done) == len(waiting):
                    self.waiting = None
            self.announce(done)
            if len(done) == len(waiting):
                return

    # ---- the routes

    def named(self, artifact_id):
        raise NotImplementedError("the Host says where its artifacts are")

    def one(self, artifact_id):
        found = self.named(artifact_id)
        if found is None:
            raise Said(404, "artifact_not_found", "There is no such artifact.")
        return found

    def told(self, artifact_id, sent, note=None):
        link = self.links.get(artifact_id)
        said = {"ok": True, "artifact_id": artifact_id, "org_sync": link, "sent": sent, "taken_out": (link or {}).get("taken_out", NOTHING)}
        return {**said, "note": note} if note else said

    def tried(self, artifact, note):
        """What could not get through is not refused."""
        artifact_id = artifact["artifact_id"]
        try:
            return self.told(artifact_id, self.settle(artifact))
        except Said as why:
            if why.status != 502:
                raise
            return self.told(artifact_id, False, note)

    def share(self, artifact_id, body):
        artifact, org_id = self.one(artifact_id), body.get("org_id") or ""
        if not org_id:
            raise Said(400, "org_id_required", "Say which organization to share it with (org_id).")
        if artifact["type"] in KEPT:
            raise Said(409, "not_shareable", "This kind stays on its computer.")
        self.org(org_id)
        link = self.links.get(artifact_id)
        if link and link["state"] == "revoked":
            # Nobody reads it there any more, so it is shared anew.
            self.forget(artifact_id)
            link = None
        wish = {name: body[name] for name in ("scope", "scope_role", "members") if body.get(name)}
        if link and (link["org_id"] != org_id or link["org_artifact_id"] and wish):
            raise Said(409, "already_shared", "It is shared already: org artifact sharing.")
        if link is None:
            link = self.links[artifact_id] = {"org_id": org_id, "org_artifact_id": "", "revision": 0, "last_pushed_revision": 0,
                                              "role": "owner", "sharing_revision": 0, "taken_out": NOTHING}
        link.update(auto_push=body.get("auto_push") is not False, state="sending",
                    pending={"base_revision": link["revision"], "author": "human", "since": int(time.time() * 1000)})
        if wish:
            self.wishes[artifact_id] = wish
        try:
            return self.tried(artifact, "Not sent yet: the organization's server does not answer.")
        except Said:
            # It was refused, so it is not shared.
            if not link["org_artifact_id"]:
                self.forget(artifact_id)
            raise

    def sync(self, artifact_id, body):
        artifact, link = self.one(artifact_id), self.links.get(artifact_id)
        if link is None or body.get("org_id", link["org_id"]) != link["org_id"]:
            raise Said(409, "not_shared", "It is not shared with that organization.")
        if body.get("stop"):
            if link["state"] == "revoked":
                self.forget(artifact_id)
                return self.told(artifact_id, False)
            link.update(state="stopping")
            link.pop("failed", None)
            return self.tried(artifact, "Still shared. Will stop once the organization's server answers.")
        if body.get("over") or body.get("theirs"):
            try:
                theirs = self.ask(link["org_id"], "GET", f"/v1/artifacts/{link['org_artifact_id']}")
            except Said as why:
                if why.status != 502:
                    raise
                # It is not refused, it stays as it is, and nobody remembers it.
                link["failed"] = why.body["error"]
                return self.told(artifact_id, False, "Not decided yet: the organization's server does not answer.")
            self.take(artifact, link, theirs, keep=bool(body.get("over")))
        link["state"] = "sending" if body.get("over") or body.get("push") or link["state"] == "sending" else "live"
        return self.tried(artifact, "Not sent yet: the organization's server does not answer.")

    def take(self, artifact, link, theirs, keep=False):
        """What others made there is a version of its own here. With `keep`,
        what stood here before stands on top of it."""
        mine = self.histories.of(artifact)[-1]
        who = {name: theirs[name] for name in ("updated_by", "updated_by_name", "updated_by_agent")}
        held = {"content": theirs["content"]} if artifact["type"] in TEXTS else {}
        change = {"title": theirs["title"], "summary": theirs["summary"], "version_label": theirs["version_label"], "payload": held}
        self.histories.write(artifact, change, "unknown", theirs["updated_at"],
                             more={**who, "org_revision": theirs["revision"], "there": link["org_artifact_id"], "others": True})
        for name in ("conflict", "pending", "failed"):
            link.pop(name, None)
        link["revision"] = theirs["revision"]
        if keep:
            whole = {name: mine[name] for name in ("title", "summary", "version_label", "payload")}
            self.histories.write(artifact, whole, mine["author"], int(time.time() * 1000))
            link["pending"] = {"base_revision": theirs["revision"], "author": mine["author"], "since": int(time.time() * 1000)}

    def listed(self, artifact, row):
        """A row of its history. What others never had of a shared one is only here."""
        link = self.links.get(artifact["artifact_id"]) if self.on else None
        said = {name: value for name, value in row.items() if name not in ("there", "org_revision")}
        if link is None:
            return said
        return {**said, "org_revision": row["org_revision"]} if self.has(link, row) else {**said, "local_only": True}

    def has(self, link, row):
        return bool(link["org_artifact_id"]) and row.get("there") == link["org_artifact_id"]

    def keeps_from_others(self, artifact, number):
        """Whether revision `number` would be given to others by a way round."""
        link = self.links.get(artifact["artifact_id"]) if self.on else None
        if link is None or not link["org_artifact_id"] or link["state"] in ("revoked", "stopping"):
            return False
        return any(row["revision"] == number and not self.has(link, row) for row in self.histories.of(artifact))

    def changed(self, artifact):
        """It has a new version here, which goes there by itself."""
        link = self.links.get(artifact["artifact_id"])
        if link is None or not link["auto_push"] or link["state"] not in ("live", "sending", "conflict"):
            return
        # What was apart may fit together now.
        link.pop("conflict", None)
        link.update(state="sending", pending={"base_revision": link["revision"], "author": self.histories.of(artifact)[-1]["author"],
                                              "since": int(time.time() * 1000)})
        try:
            self.settle(artifact)
        except Said:
            pass

    def readers(self, method, org_id, name, body):
        """Who can read it, whatever it is called by: its name there, or here."""
        self.org(org_id)
        here = next((mine for mine, link in self.links.items() if link["org_id"] == org_id and name in (mine, link["org_artifact_id"])), None)
        path = f"/v1/artifacts/{self.links[here]['org_artifact_id'] if here else name}/sharing"
        now = self.ask(org_id, "GET", path)
        if method == "GET":
            return now, None
        fields = ("scope", "scope_role", "members", "expected_sharing_revision")
        as_it_is = {"scope": now["scope"], "scope_role": now["scope_role"], "expected_sharing_revision": now["sharing_revision"],
                    "members": [{"user_id": member["user_id"], "role": member["role"]} for member in now["members"]]}
        made = self.ask(org_id, "PUT", path, {**as_it_is, **{field: body[field] for field in fields if field in body}})
        if here:
            self.links[here]["sharing_revision"] = made["sharing_revision"]
        return {"ok": True, "changed": True, "sharing": made}, here

    def settings(self, org_id, body=None):
        """Whether e-mail addresses and phone numbers stay in what is shared, and whether the owner's
        other agents read what everybody there may."""
        self.org(org_id)
        mine = self.chosen.setdefault(org_id, {"scrub_contact_info": False, "personal_agent_read": True, "policy": {}})
        policy = {"contact_details": "owner_decides", "personal_agent_read": "never", **mine["policy"]}
        left = {"scrub_contact_info": policy["contact_details"] == "owner_decides", "personal_agent_read": policy["personal_agent_read"] == "owner_decides"}
        for name, on in (body or {}).items():
            if name not in left or not isinstance(on, bool):
                raise Said(400, "invalid_request", f"There is no setting {name}.")
            if not left[name] and on != (name == "scrub_contact_info"):
                raise Said(409, "org_policy_forbids", "The organization decides this for everybody in it.")
            mine[name] = on
        return {"ok": True, "org_id": org_id, "scrub_contact_info": mine["scrub_contact_info"] or not left["scrub_contact_info"],
                "personal_agent_read": mine["personal_agent_read"] and left["personal_agent_read"],
                "chosen": {name: mine[name] for name in left}, "policy": policy,
                "decided_by": {name: "owner" if by_owner else "organization" for name, by_owner in left.items()}}

    def asks(self, method, parts, body):
        """What an agent has an app do waits for its owner, who is asked on a card. None for what it only reads."""
        if method == "GET":
            return None
        if parts[2:] == ["settings"]:
            raise Said(403, "owner_only", "Only the owner changes what their computer does there.")
        if parts[0] == "artifacts":
            what = {"artifact_id": parts[1], "org_sync": self.links.get(parts[1])}
        else:
            self.org(parts[1])
            what = {"org_id": parts[1], "org_artifact_id": parts[3], "changed": False}
        return {"ok": True, "asked": what, "note": "Your user was asked on a card. Do not ask again."}

    def route(self, method, path, body, by_agent=False):
        """(status, answer, what changed here), or None where it is no route of these."""
        parts = path.strip("/").split("/")
        ours = parts[0] == "artifacts" and parts[2:] in (["share-to-org"], ["org-sync"]) or parts[0] == "orgs" and (parts[2:] == ["settings"] or parts[4:] == ["sharing"])
        try:
            asked = self.asks(method, parts, body) if by_agent and self.hears_agents and ours else None
            if asked:
                return 200, asked, None
            if parts[0] == "artifacts" and len(parts) == 3 and method == "POST" and parts[2] in ("share-to-org", "org-sync"):
                return 200, (self.share if parts[2] == "share-to-org" else self.sync)(parts[1], body), parts[1]
            if parts[0] == "orgs" and parts[2:3] == ["artifacts"] and parts[4:] == ["sharing"] and method in ("GET", "PUT"):
                return (200, *self.readers(method, parts[1], parts[3], body))
            if parts[0] == "orgs" and parts[2:] == ["settings"] and method in ("GET", "PATCH"):
                return 200, self.settings(parts[1], body if method == "PATCH" else None), None
        except Said as why:
            return why.status, why.body, None
        return None

    def control(self, ask):
        """`on` has the Host share, and `hears_agents` ask about what an agent
        has an app do. `taken_out` is what it leaves out of what it sends from
        now on, and `settings` has an organization decide something
        (its `policy`). With an `id`, `link` changes what is said of that one
        (null: nobody else reads it), and `hears` takes in what the
        organization has of it."""
        self.on = ask.get("on", self.on)
        self.hears_agents = ask.get("hears_agents", self.hears_agents)
        self.taken_out = ask.get("taken_out", self.taken_out)
        for org_id, chosen in ask.get("settings", {}).items():
            self.settings(org_id)
            self.chosen[org_id].update(chosen)
        artifact_id = ask.get("id")
        if artifact_id and "link" in ask:
            if ask["link"] is None:
                self.forget(artifact_id)
            else:
                self.links.setdefault(artifact_id, {}).update(ask["link"])
        if artifact_id and ask.get("hears"):
            link = self.links[artifact_id]
            self.take(self.one(artifact_id), link, self.ask(link["org_id"], "GET", f"/v1/artifacts/{link['org_artifact_id']}"))
        return {"ok": True, "link": self.links.get(artifact_id)}
