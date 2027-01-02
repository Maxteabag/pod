"""Calls between the two people of a direct message. Part of tests/fake_org.py.

There is no media server here. Who is in a call is said with the control
`call`, like everything else that the other person does. The limits of a call
are those of the organization's server, and `call_time` moves its clock ahead,
so that no test has to wait for them."""
import time

RING, CONNECT, AWAY, SIGN, MINUTE = 45_000, 20_000, 30_000, 10_000, 60_000
OVER = ("ended", "declined", "cancelled", "missed", "failed")
ON = ("connecting", "active")
# More calls to one person within a minute than anybody makes by hand.
CALLS_A_MINUTE = 30


def clock(ms):
    minutes, seconds = divmod(ms // 1000, 60)
    return f"{minutes:02}:{seconds:02}"


class Calls:
    """What `Org` has of calls. Callers hold `changed`."""

    def begin_calls(self):
        self.calls, self.standing = {}, {}
        # Why calls are not written down, and the number of the text that says what it means that they are.
        self.unwritten, self.locality, self.text_version = None, "local", 2
        self.scribe, self.ring_ms, self.ahead = True, RING, 0
        self.ways_in = 0

    @property
    def no_text(self):
        return self.unwritten or (None if "call_transcripts" in self.capabilities else "not_configured")

    # ---- time

    def ticks(self):
        """What the limits go by. The times in the answers are the organization's own."""
        return int(time.monotonic() * 1000) + self.ahead

    def keep_time(self):
        while True:
            time.sleep(0.2)
            with self.changed:
                self.look_at_all_calls()

    def look_at_all_calls(self):
        for call in list(self.calls.values()):
            if call["state"] not in OVER:
                self.change_call(call)

    # ---- the rules of a call

    def new_call(self, room_id, user, device, media, nonce=None, at=None, agent=None):
        room = self.rooms[room_id]
        peer = next(other for other in room["people"] if other != user)
        at = self.now() if at is None else at
        call = dict(
            id=f"call_{self.word}_{len(self.calls) + 1}", room=room_id, media=media, state="ringing", reason=None,
            people=(user, peer), agent=agent, nonce=nonce, silent=room["settings"][peer]["calls"] == "silent", created=at,
            expires=at + self.ring_ms, answered=None, active=None, ended=None, device={user: device}, joined={}, left={},
            away={}, consent={user: "unasked", peer: "unasked"}, source={}, signs=set(), transcript=("off", None),
            artifact=None, text=None, recorded=False, revision=0, begun=self.ticks(), since=self.ticks(), waits=self.ticks())
        self.calls[call["id"]] = call
        return call

    def change_call(self, call, act=None):
        """Brings a call up to date, has `act` do something to it, and tells both what became of it."""
        for step in (lambda call: self.pass_time(call), act):
            if step is not None:
                before = self.described(call, call["people"][0])
                step(call)
                self.settle(call)
                if self.described(call, call["people"][0]) != before:
                    self.tell_call(call)
        return call

    def pass_time(self, call):
        waited = self.ticks() - call["since"]
        if call["state"] == "ringing" and waited >= self.ring_ms:
            self.finish(call, "missed")
        elif call["state"] == "connecting" and waited >= CONNECT:
            self.finish(call, "failed", "no_media")
        elif call["state"] == "active" and call["away"] and self.ticks() - min(call["away"].values()) >= AWAY:
            self.finish(call, "ended", "connection_lost")

    def is_in(self, call, user):
        return user in call["joined"] and user not in call["left"]

    def holds(self, call, user):
        """Whoever calls and whoever answered takes no other call. To be rung is not yet to be in one."""
        return call["state"] in ON or call["state"] == "ringing" and call["people"][0] == user

    def finish(self, call, state, reason=None):
        ended = self.now()
        for user in call["people"]:
            if self.is_in(call, user):
                call["left"][user] = ended
        call.update(state=state, reason=reason, ended=ended)
        detail = call["transcript"][1]
        self.transcribe(call, ("processing", None) if call["recorded"]
                        else ("off", "sign_not_shown") if detail == "waiting_for_sign"
                        else ("failed", "transcriber_unavailable") if detail == "waiting_for_scribe"
                        else ("off", detail))

    def own_device(self, call, user, device):
        own = call["device"].get(user)
        if own is None:
            self.refuse(409, "not_answered", "answer the call first")
        if own != device:
            self.refuse(409, "answered_elsewhere", "another device is in this call")

    def not_over(self, call):
        if call["state"] in OVER:
            self.refuse(409, "call_over", "this call is over")

    def answer_call(self, call, user, device):
        self.not_over(call)
        if call["people"][0] == user:
            self.refuse(409, "own_call", "the other person answers this call")
        if call["state"] in ON:
            return self.own_device(call, user, device)
        call["device"][user] = device
        call.update(state="connecting", answered=self.now(), since=self.ticks())

    def leave_call(self, call, user, device):
        if call["state"] == "ringing":
            self.finish(call, "cancelled" if call["people"][0] == user else "declined")
        elif call["state"] in ON:
            self.own_device(call, user, device)
            self.finish(call, "ended", "hangup")

    def call_replaced(self, call, user, device):
        if call["state"] not in OVER:
            self.own_device(call, user, device)
            self.finish(call, "ended", "security")

    def rejoin_call(self, call, user, device):
        self.not_over(call)
        self.own_device(call, user, device)
        call["signs"].discard(user)

    def be_in(self, call, user, here):
        """What the media server sees."""
        if call["state"] in OVER or here == self.is_in(call, user):
            return
        if here:
            call["joined"].setdefault(user, self.now())
            call["left"].pop(user, None)
            call["away"].pop(user, None)
        else:
            call["left"][user], call["away"][user] = self.now(), self.ticks()
        if call["state"] == "connecting" and all(self.is_in(call, one) for one in call["people"]):
            call.update(state="active", active=self.now(), since=self.ticks())

    # ---- having it written down

    def rule(self, call, user):
        """What the person said beforehand comes to in this call."""
        said = self.standing.get(user)
        if said is None or said["text"] != self.text_version:
            return "unanswered"
        chat = self.rooms[call["room"]]["settings"][user]["transcribe"]
        if chat == "never" or chat == "default" and said["answer"] == "off":
            return "never"
        if chat == "always":
            return "chat_setting"
        return "standing" if chat == "default" and said["answer"] == "always" else "ask"

    def settle(self, call):
        if call["state"] in OVER:
            return
        on = call["state"] in ON
        if on and self.no_text is None:
            for user in call["people"]:
                self.reconsider(call, user)
        now = self.wanted(call, on)
        if now[0] == "off" and now[1] != "sign_not_shown":
            call["signs"].clear()
        self.transcribe(call, now)

    def reconsider(self, call, user):
        rule, consent = self.rule(call, user), call["consent"][user]
        from_before = consent == "yes" and call["source"][user] != "call"
        if rule == "never" and consent == "yes":
            call["consent"][user] = "withdrawn"
        elif rule == "unanswered" and consent == "yes" or rule == "ask" and from_before:
            call["consent"][user] = "unasked"
        elif rule in ("chat_setting", "standing") and (consent == "unasked" or from_before):
            call["consent"][user], call["source"][user] = "yes", rule

    def wanted(self, call, on):
        said = set(call["consent"].values())
        if self.no_text is not None:
            return "off", "unavailable" if said == {"yes"} or call["recorded"] else None
        if "withdrawn" in said:
            return "off", "withdrawn"
        if "no" in said:
            return "off", "declined"
        if not on or said != {"yes"}:
            return "off", None
        if call["signs"] != set(call["people"]):
            waiting, refused = ("waiting", "waiting_for_sign"), ("off", "sign_not_shown")
            waited = call["transcript"] == waiting and self.ticks() >= call["waits"] + SIGN
            return refused if waited or call["transcript"] == refused else waiting
        return ("recording", None) if call["state"] == "active" and self.scribe else ("waiting", "waiting_for_scribe")

    def transcribe(self, call, now):
        if call["transcript"] != now:
            call.update(transcript=now, waits=self.ticks(), recorded=call["recorded"] or now[0] == "recording")

    def agree(self, call, user, device):
        self.not_over(call)
        self.own_device(call, user, device)
        if self.no_text is not None:
            self.refuse(409, "transcription_unavailable", "calls are not transcribed here")
        rule = self.rule(call, user)
        if rule == "unanswered":
            self.refuse(409, "consent_unanswered", "answer what transcription is, once, before you agree to it in a call")
        if rule == "never":
            self.refuse(409, "transcription_off", "you have turned transcription off")
        call["consent"][user], call["source"][user] = "yes", "call"

    def object(self, call, user):
        self.not_over(call)
        call["consent"][user] = "withdrawn" if call["consent"][user] in ("yes", "withdrawn") else "no"

    def sign_call(self, call, user, device, shown):
        self.not_over(call)
        self.own_device(call, user, device)
        (call["signs"].add if shown else call["signs"].discard)(user)
        if not shown and set(call["consent"].values()) == {"yes"}:
            self.transcribe(call, ("off", "sign_not_shown"))

    def write_down(self, call, said, state="ready", gaps=(), detail=None):
        """What was recorded has become text, or could not. Nothing comes of what was deleted meanwhile."""
        if call["transcript"][0] == "deleted":
            return
        if state in ("ready", "partial"):
            names = [self.members[user]["display_name"] for user in call["people"]]
            lines = [(at, f"**{self.members[user]['display_name']}** {clock(at)}  {words}") for user, at, words in said]
            lines += [(start, f"_Transcription paused {clock(start)}–{clock(end)}_") for start, end in gaps]
            lasted = max([at for at, _ in lines] or [0]) + 2_000
            head = f"# Call between {names[0]} and {names[1]}\n2026-01-01 00:00 UTC · {lasted // 60_000} min · transcribed with consent from both\n\n"
            row = self.publish(call["people"][0], dict(
                title=f"Call between {names[0]} and {names[1]}", artifact_kind="call_transcript", transcript=True,
                content_type="text/markdown", content=head + "".join(f"{line}  \n" for _, line in sorted(lines)),
                scope=f"room:{call['room']}", source_room_id=call["room"]))
            call["artifact"] = row["artifact_id"]
            call["text"] = dict(
                schema="pod.call-transcript/1", call_id=call["id"], room_id=call["room"], artifact_id=row["artifact_id"], state=state,
                started_at=call["active"], duration_ms=lasted,
                speakers=[dict(user_id=self.uid(user), display_name=name) for user, name in zip(call["people"], names)],
                segments=[dict(speaker=self.uid(user), start_ms=at, end_ms=at + 1_500, language="en", text=words) for user, at, words in said],
                gaps=[dict(start_ms=start, end_ms=end, reason="paused", speaker=None) for start, end in gaps],
                engine=dict(model="example", locality=self.locality))
        self.transcribe(call, (state, detail))

    def delete_text(self, call, user):
        if call["state"] not in OVER:
            self.refuse(409, "call_not_over", "the call is not over; stop the transcription instead")
        if call["transcript"][0] == "deleted":
            return
        if not call["recorded"]:
            self.refuse(404, "transcript_not_found", "this call has no transcript")
        if self.artifacts.pop(call["artifact"], None):
            self.tell("artifact_deleted", dict(room_id=call["room"], artifact_id=call["artifact"], deleted_by=self.uid(user),
                                               ts_ms=self.now()), call["people"])
        call.update(artifact=None, text=None)
        self.transcribe(call, ("deleted", None))

    # ---- what is told

    def described(self, call, user):
        caller, callee = call["people"]
        return dict(
            call_id=call["id"], org_id=self.org_id, room_id=call["room"], media=call["media"], state=call["state"],
            end_reason=call["reason"], ring=call["state"] == "ringing" and user == callee and not call["silent"],
            caller_user_id=self.uid(caller), callee_user_id=self.uid(callee), started_by_agent=call["agent"],
            created_at=call["created"], expires_at=call["expires"],
            answered_at=call["answered"], active_at=call["active"], ended_at=call["ended"],
            people=[dict(user_id=self.uid(one), display_name=self.members[one]["display_name"], connected=self.is_in(call, one),
                         joined_at=call["joined"].get(one), left_at=call["left"].get(one), consent=call["consent"][one],
                         consent_source=call["source"].get(one) if call["consent"][one] == "yes" else None,
                         sign_shown=one in call["signs"]) for one in call["people"]],
            transcription=dict(available=self.no_text is None, reason=self.no_text,
                               locality=None if self.no_text == "not_configured" else self.locality),
            transcript_state=call["transcript"][0], transcript_detail=call["transcript"][1],
            transcript_artifact_id=call["artifact"], revision=call["revision"])

    def call_news(self, call):
        return dict(room_id=call["room"], call_id=call["id"], state=call["state"], media=call["media"],
                    caller_user_id=self.uid(call["people"][0]), expires_at=call["expires"],
                    transcript_state=call["transcript"][0], revision=call["revision"])

    def is_quiet(self, call):
        """The one who is called is not told while it rings."""
        return call["state"] == "ringing" and call["silent"]

    def tell_call(self, call):
        call["revision"] += 1
        self.tell("call_updated", self.call_news(call), call["people"][:1] if self.is_quiet(call) else call["people"])

    def active_call(self, room_id, user):
        for call in self.calls.values():
            if call["room"] == room_id and call["state"] not in OVER and not (self.is_quiet(call) and call["people"][1] == user):
                return dict(org_id=self.org_id, **self.call_news(call))
        return None

    def last_call(self, room_id, user):
        over = [call for call in self.calls.values() if call["room"] == room_id and call["state"] in OVER]
        return self.described(over[-1], user) if over else None

    def last_call_at(self, room_id, user):
        return max((call["created"] for call in self.calls.values() if call["room"] == room_id
                    and not (self.is_quiet(call) and call["people"][1] == user)), default=0)

    # ---- the routes

    def way_into(self, call):
        self.ways_in += 1
        return dict(provider="livekit", url="wss://calls.example.test", token=f"join-token-{self.word}-{self.ways_in}",
                    expires_at=int(time.time()) * 1000 + MINUTE)

    def start_call(self, room_id, user, device, media, nonce, agent=None):
        """(status, call, whether it crossed another one). `agent`: the caller's agent that asked their app for it."""
        room = self.rooms[room_id]
        for call in self.calls.values():
            if nonce is not None and call["nonce"] == nonce and call["people"][0] == user:
                if call["room"] != room_id:
                    self.refuse(409, "client_nonce_used", "this client_nonce was used for a call in another conversation")
                return 200, self.change_call(call), False
        if room["name"]:
            self.refuse(400, "dm_required", "a call is between the two people of a direct message")
        peer = next(other for other in room["people"] if other != user)
        if self.members[peer]["status"] != "active":
            self.refuse(409, "peer_inactive", "the other person has left the organization")
        self.look_at_all_calls()
        going_on = [call for call in self.calls.values() if call["state"] not in OVER]
        held = any(self.holds(call, user) for call in going_on if user in call["people"])
        here = next((call for call in going_on if call["room"] == room_id), None)
        if held:
            self.refuse(409, "already_in_call", "you are in another call")
        if here is not None:
            return 200, self.change_call(here, lambda call: self.answer_call(call, user, device)), True
        if any(self.holds(call, peer) for call in going_on if peer in call["people"]):
            self.refuse(409, "busy", f"{self.members[peer]['display_name']} is in another call")
        lately = sum(call["people"] == (user, peer) and self.ticks() - call["begun"] < MINUTE for call in self.calls.values())
        if lately >= CALLS_A_MINUTE:
            self.refuse(429, "too_many_calls", f"wait a minute before calling {self.members[peer]['display_name']} again")
        call = self.new_call(room_id, user, device, media, nonce, agent=agent)
        self.tell_call(call)
        return 201, call, False

    def room_calls(self, method, room_id, query, body):
        """GET and POST /v1/rooms/:id/calls of the one who is signed in."""
        me = self.me
        if method == "GET":
            self.look_at_all_calls()
            limit = max(1, min(int(query.get("limit", "50")), 200))
            before = int(query["before"]) if "before" in query else None
            rows = sorted((call for call in self.calls.values() if call["room"] == room_id and (before is None or call["created"] < before)),
                          key=lambda call: -call["created"])
            page = rows[:limit]
            return 200, dict(calls=[self.described(call, me) for call in page],
                             next_before=page[-1]["created"] if len(rows) > limit else None), {}
        if "calls" not in self.capabilities:
            self.refuse(503, "calls_unavailable", "this organization has no calls")
        if body.get("media") not in ("audio", "video"):
            self.refuse(400, "invalid_media", "media is 'audio' or 'video'")
        nonce = body.get("client_nonce") or ""
        if not (1 <= len(nonce) <= 128 and all("!" <= sign <= "~" for sign in nonce)):
            self.refuse(400, "invalid_client_nonce", "client_nonce has 1 to 128 visible characters")
        agent = body.get("started_by_agent")
        if agent is not None and (not isinstance(agent, str) or not agent.strip()):
            self.refuse(400, "invalid_agent_name", "that is no name")
        status, call, crossed = self.start_call(room_id, me, "dev_desktop", body["media"], nonce, agent)
        own = call["device"].get(me) == "dev_desktop" and call["state"] not in OVER
        return status, dict(call=self.described(call, me), join=self.way_into(call) if own else None, crossed=crossed), {}

    def call_route(self, method, rest, body):
        """/v1/calls/:id and what is below it."""
        me, device = self.me, "dev_desktop"
        call = self.calls.get(rest[0]) if rest else None
        if call is None:
            self.refuse(404, "call_not_found", "call not found")
        self.room_for(call["room"], me)
        what = (method, *rest[1:])

        def done(act=None, way_in=False):
            self.change_call(call, act)
            answer = dict(call=self.described(call, me))
            return 200, dict(answer, join=self.way_into(call)) if way_in else answer, {}
        if what == ("GET",):
            return done()
        if what == ("POST", "answer"):
            self.look_at_all_calls()
            if any(other is not call and me in other["people"] and self.holds(other, me) for other in self.calls.values()):
                self.refuse(409, "already_in_call", "you are in another call")
            return done(lambda call: self.answer_call(call, me, device), way_in=True)
        if what == ("POST", "join"):
            return done(lambda call: self.rejoin_call(call, me, device), way_in=True)
        if what in (("POST", "decline"), ("POST", "cancel")) or what == ("POST", "end") and "reason" not in body:
            return done(lambda call: self.leave_call(call, me, device))
        if what == ("POST", "end"):
            if body["reason"] != "replaced":
                self.refuse(400, "invalid_reason", "reason is 'replaced', or left out")
            return done(lambda call: self.call_replaced(call, me, device))
        if what == ("POST", "consent"):
            if body.get("answer") not in ("yes", "no", "withdrawn"):
                self.refuse(400, "invalid_answer", "answer is 'yes', 'no' or 'withdrawn'")
            return done((lambda call: self.agree(call, me, device)) if body["answer"] == "yes" else lambda call: self.object(call, me))
        if what == ("POST", "sign"):
            if not isinstance(body.get("shown"), bool):
                self.refuse(400, "invalid_request", "shown is true or false")
            return done(lambda call: self.sign_call(call, me, device, body["shown"]))
        if what == ("GET", "transcript"):
            if call["transcript"][0] == "deleted":
                self.refuse(410, "transcript_deleted", "this transcript was deleted")
            if call["text"] is None:
                self.refuse(404, "transcript_not_found", "this call has no transcript")
            return 200, call["text"], {}
        if what == ("DELETE", "transcript"):
            return done(lambda call: self.delete_text(call, me))
        self.refuse(404, "not_found", "no such route")

    def consent_route(self, method, body):
        """What the one who is signed in has answered once for all calls."""
        if method == "PUT":
            if body.get("answer") not in ("always", "ask", "off"):
                self.refuse(400, "invalid_answer", "answer is 'always', 'ask' or 'off'")
            if body.get("text_version") != self.text_version:
                self.refuse(409, "consent_text_outdated", "another text is current; show that one and ask again")
            self.standing[self.me] = dict(answer=body["answer"], text=self.text_version, at=self.now())
            self.look_at_all_calls()
        said = self.standing.get(self.me)
        holds = said is not None and said["text"] == self.text_version
        return dict(answer=said["answer"] if holds else None, text_version=said["text"] if said else self.text_version,
                    current_text_version=self.text_version, locality=None if self.no_text == "not_configured" else self.locality,
                    answered_at=said["at"] if holds else None, available=self.no_text is None, reason=self.no_text)

    # ---- what the others do

    def call_control(self, what, ask):
        """None when it is about something else."""
        if what == "call_time":
            self.ahead += ask["ms"]
        elif what == "call_rules":
            # {"ring_ms", "unwritten": why calls do not become text, "text_version", "scribe": whether it comes}
            for name in ("ring_ms", "unwritten", "text_version", "scribe"):
                setattr(self, name, ask.get(name, getattr(self, name)))
            for user, answer in ask.get("standing", {}).items():
                self.standing[user] = dict(answer=answer, text=self.text_version, at=self.now())
        elif what == "call":
            return self.somebody_calls(ask)
        else:
            return None
        self.look_at_all_calls()
        return dict(ok=True)

    def somebody_calls(self, ask):
        """{"by", "does"}: one of the two does something about the newest call between them, who are the one who is
        signed in and "with", or those "between" whom it is."""
        user, does = ask.get("by", "bob"), ask["does"]
        pair = ask.get("between") or (self.me, ask.get("with", user if user != self.me else "bob"))
        room_id = self.room_of(*pair, make=True)
        device = ask.get("device", f"dev_{user}")
        if does == "start":
            _, call, _ = self.start_call(room_id, user, device, ask.get("media", "audio"), None, ask.get("agent"))
            return dict(call=self.described(call, self.me))
        if does == "past":
            # A call from before, as it is in the chat.
            call = self.new_call(room_id, user, device, ask.get("media", "audio"), at=ask.get("ts_ms"), agent=ask.get("agent"))
            call.update(state=ask["state"], reason=ask.get("reason"), ended=call["created"] + ask.get("lasted_ms", 0) + 5_000, revision=3)
            if "lasted_ms" in ask:
                call.update(answered=call["created"] + 4_000, active=call["created"] + 5_000)
            return dict(call=self.described(call, self.me))
        call = [call for call in self.calls.values() if call["room"] == room_id][-1]
        acts = dict(
            answer=lambda call: self.answer_call(call, user, device), end=lambda call: self.leave_call(call, user, device),
            join=lambda call: self.rejoin_call(call, user, device), replaced=lambda call: self.call_replaced(call, user, device),
            removed=lambda call: self.finish(call, "ended", "person_removed"),
            yes=lambda call: self.agree(call, user, device), no=lambda call: self.object(call, user),
            sign=lambda call: self.sign_call(call, user, device, True), unsign=lambda call: self.sign_call(call, user, device, False),
            written=lambda call: self.write_down(call, ask.get("said", ()), ask.get("state", "ready"), ask.get("gaps", ()), ask.get("detail")),
            delete=lambda call: self.delete_text(call, user))
        acts["in"] = lambda call: self.be_in(call, user, True)
        acts["out"] = lambda call: self.be_in(call, user, False)
        self.change_call(call, acts[does])
        return dict(call=self.described(call, self.me))
