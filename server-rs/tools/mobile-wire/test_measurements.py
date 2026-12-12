"""Cheap accounting invariants. No network, simulator or Host required."""

import io
from unittest import TestCase

from analyze import audit, mixed_totals, summarize
from handoff import check_post
from pages import page_if_current
from probe import replay_counters, sample_queue, saved_identities
from voice import frame, read_frame
from wire import patch


class FrameBuffer(io.BytesIO):
    def sendall(self, data):
        self.write(data)


class FrameTests(TestCase):
    def test_control_and_both_extended_lengths_with_masking(self):
        for masked in (False, True):
            for n, extra in [(0, 0), (125, 0), (126, 2), (65535, 2), (65536, 8)]:
                with self.subTest(mask=masked, n=n):
                    payload = b"\x7f" * n
                    wire = FrameBuffer()
                    sent = frame(wire, 2, payload, masked)
                    self.assertEqual(sent, n + 2 + extra + (4 if masked else 0))
                    wire.seek(0)
                    self.assertEqual(read_frame(wire, masked), (2, payload, sent))

    def test_copy_literal_and_digest(self):
        # sha256("abc"), output length 3, copy 2 from offset 1, literal 'c'.
        digest = bytes.fromhex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        records = bytes([3, 5, 1, 2, 99])
        self.assertEqual(patch(digest + records, b" ab"), b"abc")
        for bad in [
            digest + bytes([3, 5, 2, 2, 99]),
            digest + records[:-1],
            digest + records + b"\x00",
            bytes(32) + records,
        ]:
            with self.assertRaises((RuntimeError, IndexError, ValueError)):
                patch(bad, b" ab")

    def test_shared_chunk_is_counted_once(self):
        record = {
            "kind": "sse",
            "up": 0,
            "down": 23,
            "body": 17,
            "decoded": 6,
            "events": [{"name": "comment", "decoded": 3}] * 2,
        }
        totals = summarize([record])
        self.assertEqual(totals["events"], {"comment": 2})
        self.assertEqual(totals["total"], 23)
        with self.assertRaises(ValueError):
            summarize([{**record, "decoded": 5}])

    def test_rejects_fabricated_lengths_and_304_content(self):
        first = {
            "kind": "http",
            "method": "GET",
            "name": "/peers",
            "up": 70,
            "down": 102,
            "headers": 100,
            "body": 2,
            "status": 200,
        }
        for wrong in [
            {**first, "down": 101},
            {**first, "status": 304},
            {"kind": "sse", "up": 0, "body": 17, "down": 22},
            {"kind": "ws", "name": 1, "body": 100, "up": 102, "down": 0},
        ]:
            with self.assertRaises(ValueError):
                audit({"records": [first, wrong], "proof": {}})


class PageTests(TestCase):
    def test_only_the_authenticated_current_projection_can_replace_an_http_read(self):
        prior = {
            "latest_revision": 42,
            "conversation_id": "conv",
            "coordination": {"visibility": "hide"},
        }
        page = dict(
            **{**prior, "latest_revision": 45},
            turns=[{"revision": 42}, {"revision": 45}],
            has_more=False,
            replace_required=False,
            missing=False,
            includes_automated=False,
            last_message="A new answer",
        )
        event = {
            "session": "pilot",
            "agent_id": "A",
            "conversation_id": "conv",
            "rows_from": 40,
            "head_revision": 44,
            "rows": page,
        }

        def apply(**changes):
            return page_if_current({**event, **changes}, prior, "pilot", "A")

        self.assertEqual(apply(), {**page, "turns": [{"revision": 45}]})
        for change in [
            {"session": "other"},
            {"agent_id": "other"},
            {"conversation_id": "outdated"},
            {"words_withheld": True},
            {"rows_from": 43},
            {"rows_from": 0},
            {"head_revision": 46},
            {"rows": None},
            {"rows": []},
        ]:
            with self.subTest(change=change):
                self.assertIsNone(apply(**change))
        for change in [
            {"latest_revision": 42},
            {"includes_automated": True},
            {"missing": True},
            {"has_more": True},
            {"replace_required": True},
            {"coordination": {"visibility": "show"}},
        ]:
            with self.subTest(change=change):
                self.assertIsNone(apply(rows={**page, **change}))


class MatchedWorkloadTests(TestCase):
    def test_shared_writes_enter_each_side_exactly_once_and_only_real_reads_are_charged(self):
        records = []

        def row(n, phase, method, path):
            return {
                "kind": "http",
                "phase": phase,
                "turn": n,
                "method": method,
                "name": path,
                "up": 5,
                "down": 10,
                "headers": 9,
                "body": 1,
                "status": 200,
            }

        for n in [1, 2]:
            for path in ["/send", "/artifacts", "/desktop-presence"]:
                records.append(row(n, "shared", "POST", path))
            for source in ["cursor", "pages"]:
                for path in ["/agents/snapshot", "/artifacts"]:
                    records.append(row(n, source, "GET", path))
                if source == "cursor" or n == 1:
                    records.append(row(n, source, "GET", "/log"))
        capture = {
            "records": records,
            "options": {"turns": 2, "mixed": True, "client": True},
            "proof": {
                "seconds": 60,
                "matched_lists": 4,
                "stored": 2,
                "swift": 1,
                "reads": [{"turn": 1, "carried": False}, {"turn": 2, "carried": True}],
            },
        }
        totals = mixed_totals(capture)
        self.assertEqual(totals["before"]["total"], 12 * 15)
        self.assertEqual(totals["after"]["total"], 11 * 15)
        self.assertEqual(totals["after"]["bytes_per_turn"], 82.5)
        self.assertEqual(totals["after"]["bytes_per_minute"], 165)

        # Idle controls differ by design. They cost bytes on one leg only.
        def control(name, number=None):
            return {
                "kind": "sse",
                "name": "chunk",
                "up": 0,
                "down": 10,
                "decoded": 64,
                "body": 5,
                "phase": "cursor",
                "turn": 1,
                "events": [{"name": name, "id": number, "decoded": 64}],
            }

        with_beat = mixed_totals({**capture, "records": records + [control("heartbeat")]})
        self.assertEqual(with_beat["before"]["total"], 190)
        self.assertEqual(with_beat["before"]["events"], {"heartbeat": 1})
        for event in [control("heartbeat", 1), control("agent-state", 2)]:
            with self.assertRaises(ValueError):
                mixed_totals({**capture, "records": records + [event]})
        for bad in [
            records[1:],
            records + [records[0]],
            records + [row(2, "pages", "GET", "/log")],
        ]:
            with self.assertRaises(ValueError):
                mixed_totals({**capture, "records": bad})


class OutboxOrderTests(TestCase):
    def test_sample_rejects_a_changed_follower_during_blackout(self):
        original = [
            {
                "text": f"Saved message {n} 📨",
                "session": "chat",
                "clientMsgID": str(n),
                "deliveryDisposition": "prepared",
            }
            for n in range(3)
        ]
        ids = saved_identities(original, "chat", 3, "prepared")
        states = ["prepared"]
        for disposition in ["prepared", "inFlight", "inFlight", "unconfirmed"]:
            current = [{**original[0], "deliveryDisposition": disposition}, *original[1:]]
            sample_queue(current, "chat", ids, states)
            for change in [{"clientMsgID": "wrong"}, {"deliveryDisposition": "inFlight"}]:
                with self.assertRaises(RuntimeError):
                    sample_queue([*current[:2], {**current[2], **change}], "chat", ids, states)
        self.assertEqual(states, ["prepared", "inFlight", "unconfirmed"])

    def test_replay_counters_exclude_every_blackout_drop(self):
        before = {"packets": 0, "drops": 9, "bytes": 0}
        after = {"packets": 282, "drops": 77, "bytes": 41371}
        self.assertEqual(replay_counters(before, after), {**after, "drops": 68})
        self.assertEqual(replay_counters(before, before)["drops"], 0)
        with self.assertRaises(RuntimeError):
            replay_counters(after, before)

    def test_rejects_overtaking_rebinding_and_identity_reuse(self):
        rows = [
            {
                "text": f"Saved message {n} 📨",
                "session": "chat",
                "clientMsgID": str(n),
                "deliveryDisposition": "prepared",
            }
            for n in range(3)
        ]
        ids = saved_identities(rows, "chat", 3, "prepared")
        rows[0]["deliveryDisposition"] = "unconfirmed"
        self.assertEqual(ids, saved_identities(rows, "chat", 3, "unconfirmed"))
        for changed in [
            {"session": "other"},
            {"deliveryDisposition": "inFlight"},
            {"clientMsgID": "2"},
            {"text": "changed"},
        ]:
            with self.assertRaises(RuntimeError):
                saved_identities(
                    [rows[0], {**rows[1], **changed}, rows[2]], "chat", 3, "unconfirmed"
                )
        with self.assertRaises(RuntimeError):
            saved_identities(rows[::-1], "chat", 3, "unconfirmed")


class HandoffTests(TestCase):
    @staticmethod
    def capture():
        def get(path, phase):
            return {
                "kind": "http",
                "method": "GET",
                "name": path,
                "status": 200,
                "phase": phase,
                "up": 50,
                "down": 12,
                "headers": 10,
                "body": 2,
            }

        records = [get("/peers", "setup"), get("/log", "blackout")]
        attempts = []
        stages = []

        def post(phase, path):
            return {
                **get("/send", phase),
                "kind": "client-http",
                "method": "POST",
                "path_index": path,
            }

        for route, (n, ordinals) in enumerate(
            [(1, [1]), (2, [1, 2]), (4, [2, 3, 4]), (6, [4, 5, 6])], 2
        ):
            stages.append(
                {
                    "accepted": n,
                    "saved": 7 - n,
                    "attempts": ordinals,
                    "route": route,
                    "loss": {"packets": 4, "drops": 1},
                }
            )
            attempts.extend(ordinals)
            records.extend(post(f"hold-{n}", route) for _ in ordinals)
            records[-1]["withheld"] = True
            records.append(
                {
                    "kind": "fault",
                    "name": "held-response-then-client-and-host-restart",
                    "phase": f"hold-{n}",
                    "up": 0,
                    "down": 0,
                }
            )
            records.append(get("/peers", "restarted"))
            records.append(get("/log", f"post-restart-{n}"))
        records.extend([post("last-ack", 6), get("/log", "final-check")])
        records.append({**get("/log", "final-check"), "kind": "client-http"})
        proof = {
            "sent": 6,
            "stored": 6,
            "lost": 0,
            "duplicates": 0,
            "ordered": True,
            "first_deferred": 5,
            "blocked": {"packets": 0, "drops": 8},
            "offline": {"packets": 0, "drops": 0, "bytes": 0},
            "crashes": stages,
            "attempts": attempts + [6],
            "final_counters": {"packets": 3, "drops": 0},
            "impaired_drops": 4,
            "request_bytes": 500,
            "response_bytes": 120,
        }
        return {"options": {"handoff": True, "turns": 6}, "proof": proof, "records": records}

    def test_a_deduplicated_response_cannot_hide_a_changed_payload(self):
        seen = {}
        body = {"client_msg_id": "u", "text": "saved", "trace_id": "t", "session": "s"}

        def check(**changes):
            return check_post({**body, **changes}, "s", ["u"], ["saved"], ["t"], seen)

        self.assertEqual(check(), 1)
        self.assertEqual(check(), 1)
        for key in [*body.keys(), "other"]:
            with self.assertRaises(RuntimeError):
                check(**{key: "changed"})

    def test_unconfirmed_send_is_counted_in_history_and_saved_queue(self):
        trial = self.capture()
        audit(trial)
        for change in [{"saved": 2}, {"attempts": [3, 4]}, {"route": 3}, {"accepted": 5}]:
            altered = self.capture()
            altered["proof"]["crashes"][2].update(change)
            with self.assertRaises(ValueError):
                audit(altered)

    def test_a_missing_read_wrong_route_or_incorrect_transfer_fails_the_trial(self):
        for change in [
            {"withheld": True},
            {"path_index": 5},
            {"phase": "hold-6"},
            {"status": 500},
            {"up": 51},
            {"body": 0, "down": 10},
        ]:
            trial = self.capture()
            trial["records"][-3].update(change)
            with self.assertRaises(ValueError):
                audit(trial)
        for n in (-1, -2, -4, -5, -6):
            trial = self.capture()
            trial["records"].pop(n)
            with self.assertRaises(ValueError):
                audit(trial)


class InterfaceTests(TestCase):
    @staticmethod
    def sample():
        def snapshot(t, size, packets, connections):
            return {
                "begin": t,
                "end": t + 0.001,
                "bytes": size,
                "stream_bytes": 75 if t < 6 else 90,
                "rx_bytes": size,
                "packets": packets,
                "rx_packets": packets,
                "InSegs": packets,
                "OutSegs": packets,
                "RetransSegs": 0,
                "ActiveOpens": connections,
                "PassiveOpens": connections,
            }

        def get(path, turn=0, method="GET"):
            return {
                "name": path,
                "turn": turn,
                "method": method,
                "kind": "http",
                "phase": "active" if turn else "setup",
                "status": 200,
                "t": turn + 2,
                "up": 100,
                "headers": 60,
                "body": 15,
                "down": 75,
            }

        records = [get("/peers"), {**get("/events"), "phase": "open", "t": 0.1}]
        for n in (1, 2):
            records.extend(
                get(route, n, "POST") for route in ("/send", "/desktop-presence", "/artifacts")
            )
            records.extend(get(route, n) for route in ("/artifacts", "/agents/snapshot"))
            if n == 1:
                records.append(get("/log", n))
        records.append(
            {
                "name": "chunk",
                "kind": "sse",
                "turn": 2,
                "phase": "active",
                "t": 4.5,
                "events": [{"name": "transcript-updated", "page": True, "id": 824}],
                "body": 10,
                "decoded": 11,
                "up": 0,
                "down": 15,
            }
        )
        return {
            "options": {
                "link_stats": "pages",
                "mobile": True,
                "reuse_http": True,
                "turns": 2,
                "idle": 1,
                "seconds": 3,
            },
            "proof": {
                "page_ids": [None, 824],
                "counters": [
                    snapshot(0.5, 300, 2, 1),
                    snapshot(2, 300, 2, 1),
                    snapshot(6, 4100, 40, 2),
                ],
            },
            "records": records,
        }

    def test_loopback_is_counted_once_and_one_connection_can_serve_eleven_requests(self):
        trial = self.sample()
        summary = audit(trial)["interface"]
        self.assertEqual(summary["idle"]["bytes"], 0)
        self.assertEqual(summary["active"]["bytes"], 3800)
        self.assertEqual(summary["active"]["application"], 11 * 175 + 15)
        self.assertEqual(summary["active"]["requests"], 11)
        self.assertEqual(summary["active"]["ActiveOpens"], 1)

    def test_inconsistent_counters_boundaries_or_reused_connection_reject_the_sample(self):
        for change in [
            {"rx_bytes": 4101},
            {"stream_bytes": 75},
            {"bytes": 1000, "rx_bytes": 1000},
            {"packets": 1, "rx_packets": 1},
            {"begin": 5, "end": 4},
            {"begin": 4},
            {"RetransSegs": -1},
            {"ActiveOpens": 3, "PassiveOpens": 3},
        ]:
            with self.subTest(change=change):
                trial = self.sample()
                sample = trial["proof"]["counters"][-1]
                self.assertTrue(any(sample[k] != value for k, value in change.items()))
                sample.update(change)
                with self.assertRaises(ValueError):
                    audit(trial)

    def test_a_missing_get_needs_a_corresponding_carried_page(self):
        for key in ("page", "cursor", "coverage", "clock", "event", "identity"):
            trial = self.sample()
            if key == "event":
                trial["records"][-1]["events"][0]["name"] = "agent-state"
            if key == "identity":
                trial["proof"]["page_ids"][1] = 123
            if key == "page":
                trial["records"][-1]["events"][0]["page"] = False
            if key == "cursor":
                trial["options"]["link_stats"] = "cursor"
            if key == "clock":
                trial["records"][-1]["t"] = 6.0001
            if key == "coverage":
                trial["proof"]["page_ids"].reverse()
            with self.assertRaises(ValueError):
                audit(trial)

    def test_removing_a_kernel_received_chunk_fails_even_without_any_carried_pages(self):
        trial = self.sample()
        trial["options"]["link_stats"] = "cursor"
        trial["proof"]["page_ids"] = [None, None]
        old = next(r for r in trial["records"] if r["name"] == "/log")
        trial["records"].insert(-1, {**old, "turn": 2, "t": 4})
        trial["records"][-1]["events"] = [{"name": "agent-state", "id": 824}]
        audit(trial)
        trial["records"].pop()
        with self.assertRaisesRegex(ValueError, "misses kernel bytes"):
            audit(trial)
