"""What the fake organization keeps of what its members decide about their own devices, agents and computers."""
from urllib.parse import unquote

FIRST = dict(new_devices="ask", agents_read_chats="invited", before_sharing="clean",
             agents_may=dict(write="never", seat="asked", share="asked", call="asked", decide="never"))
WORDS = dict(new_devices=("ask", "open"), agents_read_chats=("invited", "all"), before_sharing=("clean", "keep"))


class Own:
    """What `Org` has of it. Callers hold `changed`."""

    def begin_own(self):
        # None: this organization is from before such settings.
        self.own = None
        # Those whose agents all read along, and since when.
        self.reading = {}
        self.away_for = set()

    def own_settings(self):
        return {} if self.own is None else dict(settings=self.own)

    def own_changed(self, what):
        """Each device of the member hears of it, and nobody else."""
        self.tell("me_updated", dict(change=what), (self.me,))

    def agents_of(self, room):
        return {} if self.own is None else dict(agents_of=[self.uid(user) for user in room["people"] if user in self.reading])

    def read_notices(self, room):
        return [dict(type="agents_read", user_id=self.uid(user), host_managed=self.is_overseen(user), ts_ms=at)
                for user, at in self.reading.items() if user in room["people"]]

    def is_overseen(self, user):
        """The organization runs one of the computers that read along with them."""
        return any(host["owner"] == user and host["managed"] and host_id not in self.away_for for host_id, host in self.hosts.items())

    def reads_all(self, user, on):
        """Each chat of theirs says it to both."""
        if on == (user in self.reading):
            return
        if on:
            self.reading[user] = self.now()
        else:
            del self.reading[user]
        self.reading_changed(user)

    def reading_changed(self, user):
        for room_id, room in self.rooms.items():
            if user in room["people"] and not room["name"]:
                self.tell("dm_updated", dict(room_id=room_id, change="agents"), room["people"])

    def asked_by(self, headers):
        """The agent that makes a request in the member's place, and whether they asked it to."""
        name, turn = headers.get("Pod-By-Agent"), headers.get("Pod-Turn", "other")
        if name is None:
            return None
        if turn not in ("owner", "other"):
            self.refuse(400, "invalid_turn", "Pod-Turn is 'owner' or 'other'")
        if not name or not name.isascii():
            self.refuse(400, "invalid_agent_name", "that is no name")
        return unquote(name), turn == "owner"

    def leaves(self, act, agent):
        """Refuses what the member does not leave to their agents, or only if they ask for it."""
        word = self.own["agents_may"][act] if self.own else "never"
        if word != "always" and not (word == "asked" and agent and agent[1]):
            self.refuse(403, "agents_may_not", "its owner does not leave this to their agents", act=act, setting=word)

    def own_route(self, method, what, body):
        if self.own is None:
            self.refuse(404, "not_found", "no such route")
        if (method, what) == ("PATCH", ["settings"]):
            if not body:
                self.refuse(400, "empty_patch", "name at least one setting")
            for name, value in body.items():
                if name == "agents_may":
                    if any(act not in self.own[name] or may not in ("never", "asked", "always") for act, may in value.items()):
                        self.refuse(400, "invalid_settings", "an act is never, asked or always")
                elif value not in WORDS.get(name, ()):
                    self.refuse(400, "invalid_settings", "no such setting")
            for name, value in body.items():
                self.own[name] = {**self.own[name], **value} if name == "agents_may" else value
            self.reads_all(self.me, self.own["agents_read_chats"] == "all")
            self.own_changed("settings")
            return self.own_settings()
        if (method, what) == ("GET", ["hosts"]):
            return dict(hosts=[self.own_host(host_id) for host_id, host in self.hosts.items() if host["owner"] == self.me])
        if method in ("PATCH", "DELETE") and what[:1] == ["hosts"]:
            if self.hosts.get(what[1], {}).get("owner") != self.me:
                self.refuse(404, "host_not_found", "you have no such Host")
            if method == "DELETE":
                del self.hosts[what[1]]
                self.own_changed("hosts")
                return None
            self.acts_for_owner(what[1], body["for_owner"])
            return dict(host=self.own_host(what[1]))
        self.refuse(404, "not_found", "no such route")

    def own_host(self, host_id):
        host = self.hosts[host_id]
        shown = dict(host_id=host_id, name=host.get("name", "workstation"), managed=host["managed"], for_owner=host_id not in self.away_for)
        if "stolen_devices" in self.capabilities:
            by = host.get("let_in_by")
            shown["let_in_by"] = by and dict(device_id=by[0], name=by[1])
        return shown

    def leave_with(self, device_id, device, stolen):
        """The computers that are signed out with a device: a stolen one, one that nobody let in, or a computer's own. An
        organization from before it could tell a stolen one takes them each time, and those of which it does not know where
        they were allowed."""
        spares = "stolen_devices" in self.capabilities
        if spares and not stolen and device["kind"] == "app" and device["private_from_ms"] is not None:
            return []
        def goes(host):
            by = host.get("let_in_by")
            return by[0] == device_id if by else not spares
        gone = [host_id for host_id, host in self.hosts.items() if host["owner"] == self.me and goes(host)]
        for host_id in gone:
            del self.hosts[host_id]
        return gone

    def acts_for_owner(self, host_id, acts):
        (self.away_for.discard if acts else self.away_for.add)(host_id)
        owner = self.hosts[host_id]["owner"]
        if owner == self.me:
            self.own_changed("hosts")
        if owner in self.reading:
            self.reading_changed(owner)

    def own_control(self, what, ask):
        """None when it is about something else."""
        if what == "own":
            # {} for what everybody begins with, or with some of it changed.
            may = {**FIRST["agents_may"], **ask.get("agents_may", {})}
            self.own = {**FIRST, **ask, "agents_may": may}
            self.reads_all(self.me, self.own["agents_read_chats"] == "all")
            self.own_changed("settings")
        elif what == "agents_read":
            self.reads_all(ask["user"], ask["on"])
        elif what == "host":
            # One more computer of somebody's own, or one that the organization runs for them, which does not act for them by itself.
            # "let_in_by": the device on which it was allowed.
            managed, by = ask.get("managed", False), ask.get("let_in_by")
            self.hosts[ask["host_id"]] = dict(owner=ask.get("owner", self.me), managed=managed, name=ask.get("name", "workstation"),
                                              let_in_by=by and (by, self.devices[by]["name"]))
            self.acts_for_owner(ask["host_id"], ask.get("for_owner", not managed))
        else:
            return None
        return dict(ok=True)
