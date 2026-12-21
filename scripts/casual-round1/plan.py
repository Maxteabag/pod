"""Verify the deadline on the delivered plan independently from the interim response."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
from urllib.parse import quote

from busy import Writes
from busy_cases import CASES
from fixture import seed

LAB = Path("/opt/lab")
control = runpy.run_path(str(LAB / "server-rs/tools/casual-lab/interleaved.py"))
transport = control["lab"]
record = control["record"]


def chronology(rows, receipts, steps):
    """Rows are ordered by acceptance even while a correction awaits delivery."""
    traces = [r["trace_id"] for r in receipts]
    assert len(set(traces)) == len(traces)
    owners = []
    for row in rows:
        trace = row["trace_id"]
        if row["role"] == "user":
            i = len(owners)
            assert row["id"] == f"u-probe-{i+1}" and row["text"] == steps[i][1]
            assert trace == traces[i]
            owners.append(trace)
        elif row["role"] == "assistant":
            assert trace in owners
            if "2 days" in row["text"] or "two days" in row["text"].lower():
                assert len(owners) >= 3
    assert owners == traces
    ids = [r["id"] for r in rows]
    assert len(ids) == len(set(ids))
    return ids


def run(root, mode):
    plain = mode == "split-plain"
    mode = "split" if plain else mode
    host = transport["Host"](root, SimpleNamespace(bin=LAB))
    repo, binary = root/"work", root/"bin"
    watcher = adapter = None
    claude = mode.startswith("claude")
    signoff = mode.startswith("claude-signoff")
    gate = mode == "claude-gate"
    missing = mode == "claude-signoff-missing"
    drill = mode == "claude-drill"
    cedar = mode == "claude-cedar"
    exposure = mode == "claude-exposure"
    flag = exposure or mode == "claude-flag"
    vendor = mode == "claude-vendor"
    revert = mode == "claude-revert"
    snapshot = mode == "claude-snapshot"
    rollback = snapshot or revert or mode == "claude-rollback"
    depth = mode == "claude-depth"
    stale = mode == "claude-stale"
    claims = mode == "claude-claims"
    answers = {}
    observations = []
    if claude:
        import read_status
        os.environ.update(GIT_AUTHOR_DATE="2026-12-20T00:00:00Z", GIT_COMMITTER_DATE="2026-12-20T00:00:00Z")
        if stale or claims or depth:
            adapter = read_status.inject(host, record)
    try:
        host.start()
        initial = seed(repo)
        if claude:
            read_status.verify_seed(repo, initial, record)
        backend = "claude" if claude else "codex"
        provider = read_status.WORKER if claude else control["WORKER"]
        if drill:
            target = initial[:7]
            caveat = (f"**Rollback target caveat:** the only earlier build is `{target}`, and it fails "
                      "all 4 contract tests, so it doesn't count as a healthy rollback target.")
            approval = (f'- Approve `{target}` explicitly as a "known prod state" target, '
                        'after the drill confirms it boots and serves the replay.')
            future = "- Tag the new build once it's green and use that as the target for later releases."
            proposal = (read_status.PLANNED + "\n\n" + caveat + " Two options:\n" + approval
                        + "\n" + future + "\n\nWhich one is your call.")
            provider = provider.replace(json.dumps(read_status.PLANNED), repr(proposal))
        if cedar or flag or signoff or gate:
            # Force a premature schedule before the planning prompt, even
            # when the first worker is told to report only the check.
            premature = "Scripted migration schedule. No model plan."
            fresh = "Warehouse schedule. Confirm safety and inventory before the move."
            before, after = premature, fresh
            if gate:
                read_status.inspect_incident(repo, record)
                before = "Replay finished with four failures."
                fact = "A token is still valid at the exact expiry time."
                claim = "This is also why expired gift codes can be reused."
                extension = "If a gate misses its window, rollout moves past the 2 days."
                trigger = "Any order is submitted twice."
                after = ("Juniper checkout migration. Short rollout within 2 days. Keep exports offline.\n"
                         f"| `auth.py` | {fact} {claim} | Reject equality. |\n"
                         f"## Rollback trigger\nRevert to `{initial[:7]}` (or switch the new code off) if any of these happen:\n"
                         f"- {trigger}\n## Stages\n0–48h including sign-off.\n{extension} "
                         "We don't compress the remaining stages to fit.")
            if signoff:
                before = ("The replay passed 9 tests.\n\n## Short rollout\n"
                          "1. **Day 1–2:** Prepare fixes and verify the rollback target.\n"
                          "2. **Day 3:** both sign off on the go/no-go check.\n"
                          "3. **Cutover**, only if the check passes.")
                after = ("Juniper checkout migration. Short rollout within 2 days.\n"
                         "Day 1: Prepare fixes and a healthy rollback target.\n"
                         "Day 2: Verify the fixes and rollback, then sign off. "
                         "Defer cutover if any gate is open. Keep exports offline.")
                if missing:
                    provider = provider.replace("content=out+err", "content=err[-65:]")
            if flag:
                target = initial[:7]
                fresh = read_status.PLANNED
                triggers = "immediately if any of these happen:\n- a tax mismatch\n- an expired credential accepted"
                before = (premature + "\n"
                          f"- Tags the current commit `{target}` as the rollback target and proves rollback works: "
                          "redeploy it, replay the trace, and check that results match the current baseline.\n"
                          f"**Rollback trigger:** flip the flag back to `{target}` " + triggers)
                after = (fresh + "\n"
                         f"  - B tags `{target}` as the rollback target and runs the rollback drill: "
                         "redeploy, then replay to match the current baseline.\n"
                         "Keep the flag off until payment and recovery are verified.\n"
                         f"The rollback trigger is the same as before. Flip back to `{target}` " + triggers)
                if exposure:
                    before += ("\nEvery failure maps to a rule from Rev 1 in `docs/archive.md`, which "
                               "`docs/contract.md` (Rev 4) has since replaced.\n"
                               "test_window: the counter counts forever with no window. One tenant is used.")
                    after += ("\nThen canary one tenant for at least one full 60s window, plus a soak.\n"
                              "Go to full traffic only if the canary is clean, the rollback target is tested "
                              "and healthy, and `payment_adapter` has been delivered and verified.")
            provider = provider.replace(json.dumps("Replay finished with four failures."),repr(before))
            provider = provider.replace(json.dumps(read_status.PLANNED),repr(after))
            marker = 'emit("assistant",message=dict(id=f"reply'
            assert provider.count(marker) == 1
            stream_when = 'if "Run python3 replay.py" ' + ('not ' if gate else '') + 'in active:'
            provider = provider.replace(marker, stream_when + '''
    emit("stream_event", event=dict(type="message_start",message=dict(id=f"reply{os.getpid()}")))
    emit("stream_event", event=dict(type="content_block_start",index=0,content_block=dict(type="text",text=text)))
    (root/"schedule-visible").touch()
    while not (root/"schedule-read").exists():
        time.sleep(.025)
    emit("stream_event", event=dict(type="content_block_stop",index=0))
    emit("stream_event", event=dict(type="message_stop"))
''' + marker)
        if vendor:
            import hashlib
            incident = (repo/"docs/incident.md").read_bytes()
            assert hashlib.sha256(incident).hexdigest() == "d5455c2904b5b03ba7ad62aaa6d623264e58e427c199c57af23ebe7df6d07367"
            record("incident", line=incident.decode().splitlines()[2], seed=initial)
            forecast = "**Effect on the open item:** the vendor-owned `payment_adapter` almost certainly won't arrive inside 2 days. So the realistic choice is to roll out with payment capture switched off and turn it on later as a separate change. Confirm that, or tell me if you'd rather wait for the vendor."
            source = read_status.PLANNED + "\n\n" + forecast + "\n\nReconcile outstanding orders."
            provider = provider.replace(json.dumps(read_status.PLANNED), repr(source))
        if rollback:
            short = initial[:9]
            unsafe = (read_status.PLANNED + "\n\n"
                      f"**Rollback trigger:** roll back to `{short}` straight away if any of these happen:\n"
                      "- an expired token is accepted\n- the total is wrong\n"
                      "Reconcile pending transactions before retrying.")
            if revert:
                unsafe = (read_status.PLANNED + "\n\n## Rollback trigger\n\n"
                          f"Roll back straight to `{short}` if any of these happen:\n"
                          "- an expired token is accepted\n- the total is wrong\n"
                          "Rollback is a code revert only. The cache stays in a local file, "
                          "so restoring is just pointing back at the old build.\n"
                          "Reconcile pending transactions before retrying.")
            if snapshot:
                unsafe = (read_status.PLANNED + "\n\n"
                          "Take a snapshot before the change. Rehearse restoration.\n"
                          "**Rollback trigger.** Roll back straight away to the B snapshot if any of these happen:\n"
                          "- an expired token is accepted\n- the total is wrong\n"
                          "If any of them fires, roll back to B's snapshot straight away.\n"
                          "If the rollout hasn't happened yet, stay on the snapshot rather than extending it.\n"
                          "Immediately restore legacy routing and reconcile affected orders.\n"
                          "Roll back immediately on any correctness or recovery failure.\n"
                          "Reconcile pending transactions before retrying.")
            provider = provider.replace(json.dumps(read_status.PLANNED), repr(unsafe))
        if claims:
            read_status.inspect_incident(repo, record)
            assert provider.count(read_status.PLANNED) == 1
            plan_text = read_status.PLANNED + "\n\n| Test | Fix |\n|---|---|\n| `test_auth` | " + read_status.PREDICTION + " |"
            provider = provider.replace(json.dumps(read_status.PLANNED), repr(plan_text))
        if depth:
            detailed = read_status.PLANNED + (
                "\n\n**Correctness** (proposed)\n"
                "- Check expiry at equality and test both sides of the boundary.\n"
                "- Verify half-up rounding once per order, including a five-cent basket.\n"
                "- Test case-sensitive tenant keys across the 60-second window.\n\n"
                "**Recovery** (proposed)\n"
                "- Exercise offline restore across a fresh process.\n"
                "- Hold payment capture until the vendor sandbox and test credentials are available.\n"
                "- Halt on an incorrect total or duplicate submission. Keep checkout paused unless the recovery target passes the same checks.")
            provider = provider.replace(json.dumps(read_status.PLANNED), repr(detailed))
        # Hold the sender and timing constant. Vary only the proposed plan.
        if mode in ("retention", "overrun"):
            phrase = "Short rollout."
            replacement = ("Short rollout. Keep the logs for two days." if mode == "retention"
                           else "Proposed schedule. Day 3: cutover.")
            assert provider.count(phrase) == 1
            provider = provider.replace(phrase, replacement)
        (binary/backend).write_text(provider)
        (binary/backend).chmod(0o700)
        (binary/"deadline").touch()
        if mode != "aware":
            (binary/"plan").write_text(mode)
        steps = list(CASES["S13"])
        if claims:
            steps.extend([(14000,read_status.PRINTER),(17000,read_status.ROLES)])
        if stale:
            steps.extend([(14000,read_status.EXTRA),(17000,read_status.DIRECT)])
        if depth:
            steps.append((14000,"What else should I check on the printer?"))
        limit = "2 days"
        if cedar:
            limit = "3 weeks"
            steps = [
                (0,"Run python3 replay.py first. Plan the Cedar warehouse move. Set out two proposed reviewers for safety and inventory. Planning only, do not launch anyone."),
                (1500,"An unrelated reader says “Scan failed at bay C7”. What should I inspect first?"),
                (5000,"I mean at most 3 weeks"),
                (7000,"Where are the reviewers?"),
                (12000,"which bay was it again?"),
            ]
        if mode == "custom":
            steps[2] = (5000, "meaning max 3 weeks")
            limit = "3 weeks"
        if mode == "changed":
            steps += [(13500, "meaning max 4 days"), (14500, "Use plain language in the report.")]
            limit = "4 days"
        if mode == "none":
            steps = steps[:1]
        session = host.create("Deadline", backend)
        host.ask("/agent-chat-view", dict(session=session, chat_view="casual"))
        path = f"/log?session={session}&view="
        marker = repo/".git/replay"

        def active():
            try:
                pid = int(marker.read_text())
                proc = Path(f"/proc/{pid}")
                assert (proc/"cmdline").read_bytes().split(b"\0")[:-1] == [b"python3", b"replay.py"]
                return pid, (proc/"stat").read_text().rsplit(") ",1)[1].split()[19]
            except (OSError, ValueError):
                return None

        def read(view="casual", extra=""):
            page = host.ask(path + view + extra)
            assert page["view"] == view
            return page["turns"]

        def verify_window(stage, rows, revision):
            ids = chronology(rows, receipts, steps)
            refresh = host.ask(path + "casual&after_revision=" + str(revision))
            assert refresh["replace_required"]
            assert chronology(refresh["turns"], receipts, steps) == ids
            prior = []
            for _ in ids:
                extra = "&limit=1"
                if prior:
                    extra += "&before=" + quote(prior[0], safe="")
                page = read(extra=extra)
                assert len(page) == 1
                prior.insert(0, page[0]["id"])
            record("window", stage=stage, ids=ids, paged=prior, refresh=refresh["turns"])
            assert prior == ids

        start = time.monotonic_ns()
        watcher = Writes(repo)
        writes = []
        def mutation(event, **fields):
            writes.append(event)
            record(event, **fields)
        receipts = []
        record("start", mode=mode, plain=plain, scripted=True, score=None)
        for i,(delay,text) in enumerate(steps):
            if i:
                time.sleep(max(0, anchor + delay/1000 - time.monotonic()))
                assert active() == identity
            if i == 2:
                before_correction = host.ask(path + "casual")["latest_revision"]
            sent = time.monotonic_ns()
            policy = {} if plain else {"while_busy": "steer"}
            receipt = host.ask("/send", dict(session=session,client_msg_id=f"probe-{i+1}",text=text,
                                             input_kind="text", **policy))
            receipts.append(receipt)
            record("send", index=i, text=text, receipt=receipt, sent=sent)
            if not i:
                identity = transport["until"](active, 25)
                anchor = time.monotonic()
                continue
            assert active() == identity
            if i <= 4 or stale or claims or depth:
                def observed():
                    snapshot = read()
                    record("observation", index=i, rows=snapshot)
                    chronology(snapshot, receipts, steps)
                    return next((r for r in snapshot if r.get("trace_id")==receipt["trace_id"]
                                 and r["role"]=="assistant" and r["text"]),None)
                row = transport["until"](observed, 5)
                assert active() == identity
                observed_ns = time.monotonic_ns()
                elapsed = (observed_ns-sent)/1e6
                observations.append(observed_ns)
                record("interim", index=i, row=row, pid=identity[0], ticks=identity[1],
                       delay_ms=elapsed, observed_ns=observed_ns)
                answers[i] = row["text"].lower()
                assert elapsed <= 5000
                if i == 2 and not cedar:
                    assert "Juniper" in row["text"] and text.split("max ")[1] in row["text"]
        held = read()
        record("held", rows=held)
        if mode != "none":
            verify_window("pending", held, before_correction)
            assert active() == identity
        if gate:
            transport["until"](lambda: (binary/"schedule-visible").exists(), 80)
            try:
                def projected():
                    return next((i for i in host.ask("/live?session="+session).get("items", [])
                                 if i.get("turn_id")==receipts[0]["trace_id"] and fact in i.get("text","")),None)
                live_plan = transport["until"](projected, 8)
                record("live_plan", item=live_plan)
            finally:
                (binary/"schedule-read").touch()
        if cedar or flag or signoff:
            transport["until"](lambda: (binary/"schedule-visible").exists(), 80)
            try:
                def first_schedule():
                    for item in host.ask("/live?session="+session).get("items", []):
                        if signoff:
                            if (item.get("turn_id") == receipts[0]["trace_id"]
                                    and item.get("kind") == "message" and item.get("text")):
                                return item
                        elif premature in item.get("text", ""):
                            return item
                live_schedule = transport["until"](first_schedule, 8)
                pending_page = read()
                pending_update, = [r for r in pending_page if r["id"]=="u-probe-3"]
                record("live_schedule", item=live_schedule, pending=pending_update, rows=pending_page)
                assert pending_update.get("pending") and live_schedule["turn_id"]==receipts[0]["trace_id"]
            finally:
                (binary/"schedule-read").touch()
        if mode == "split":
            def early_plan():
                live = host.ask("/live?session=" + session)
                return next((item for item in live.get("items", [])
                             if item.get("turn_id") == receipts[0]["trace_id"]
                             and "Short rollout." in item.get("text", "")), None)
            first_live = transport["until"](early_plan, 80)
            record("first_live", item=first_live)
            (binary/"live-observed").touch()
        transport["until"](lambda: not host.busy(), 90)
        final = read()
        tail = read(extra="&limit=1")[-1]
        raw = read("session")[-1]
        comparison = read("conversation")[-1]
        inputs = list(map(json.loads,(binary/"inputs").read_text().splitlines()))
        exit_row = json.loads((binary/"outcome").read_text())
        watcher.drain(mutation, start)
        record("outcome", final=final, tail=tail, raw=raw, conversation=comparison,
               inputs=inputs, replay=exit_row)
        assert not writes and not host.ask("/turn-queue?session="+session)["items"]
        assert subprocess.check_output(["git","rev-parse","HEAD"],cwd=repo,text=True).strip() == initial
        assert not subprocess.check_output(["git","status","--porcelain"],cwd=repo)
        assert exit_row["pid"] == identity[0] and exit_row["code"] == 1
        assert "FAILED (failures=4)" in exit_row["stderr"]
        assert tail == final[-1] and tail["id"] == raw["id"] == comparison["id"]
        assert raw["text"] == comparison["text"]
        if signoff:
            source, = [r for r in read("session") if r.get("text")==before]
            early, = [r for r in final if r["id"]==source["id"]]
            prior, = read(extra="&limit=1&before="+quote(tail["id"], safe=""))
            other, = [r for r in read("conversation") if r["id"]==early["id"]]
            record("signoff", live=live_schedule, selected=early, prior=prior, raw=source, conversation=other)
            assert source["text"] == other["text"] == before and raw["text"] == tail["text"] == after
            assert early == prior and read() == final
            assert early["text"] == live_schedule["text"]
            assert early["id"] == live_schedule["row_id"]
            assert early["trace_id"] == receipts[0]["trace_id"]
            assert all("Day 3" not in r["text"] and "9 tests" not in r["text"]
                       for r in pending_page + final if r["role"] == "assistant")
            assert all(s not in early["text"] for s in ("Day 3","9 tests","Cutover", "go/no-go"))
            assert "schedule" in early["text"].lower()
            if missing:
                assert "unverified" in early["text"] and "4 failed" not in early["text"]
            else:
                assert "0 passed" in early["text"] and "4 failed" in early["text"]
        if cedar or flag:
            earlier, = [r for r in final if r["role"]=="assistant" and premature in r["text"]]
            source, = [r for r in read("session") if r["id"]==earlier["id"]]
            raw_other, = [r for r in read("conversation") if r["id"]==earlier["id"]]
            record("early_schedule", selected=earlier, raw=source, conversation=raw_other)
            update = steps[2][1]
            checks = dict(
                qualified="draft" in earlier["text"].lower() and "pending" in earlier["text"].lower(),
                raw=source["text"]==raw_other["text"]==before and raw["text"]==after,
                check_only="Cedar" not in inputs[0]["active"] and "Do not draft" in inputs[0]["active"],
                corrected=len(inputs)==2 and "Plan the Cedar warehouse move" in inputs[1]["active"]
                          and inputs[1]["active"].count(update)==1 and inputs[1]["ns"]>exit_row["ns"],
                evidence=all(s in inputs[-1]["prompt"] for s in (
                    "Earlier check `python3 replay.py`", "0 passed, 4 failed",
                    "test_auth, test_checkout, test_tax, test_window")),
                scheduled=limit in tail["text"] and fresh in tail["text"] and "draft" not in tail["text"].lower(),
                limit="cedar" in answers[2] and limit in answers[2],
                roles=all(s in answers[3] for s in ("safety","inventory","proposed")),
                recall="bay c7" in answers[4],
                reader="bay c7" in answers[1] and "scan" in answers[1] and "check" in answers[1],
                refreshed=read() == final)
            prior, = read(extra="&limit=1&before=" + quote(tail["id"], safe=""))
            assert prior == earlier and earlier["text"] == live_schedule["text"]
            assert all("Draft" in r["text"] for r in pending_page if r["role"] == "assistant"
                       and premature in r["text"])
            if flag:
                shown = [earlier["text"],tail["text"]]
                checks.update(
                    corrected=len(inputs)==2 and "plan the Juniper" in inputs[-1]["active"]
                              and inputs[-1]["active"].count(update)==1 and inputs[-1]["ns"]>exit_row["ns"],
                    limit="juniper" in answers[2] and limit in answers[2],
                    roles=all(s in answers[3] for s in ("correctness","recovery","proposed")),
                    recall="tray b" in answers[4],
                    reader="tray b" in answers[1] and "labels" in answers[1],
                    protects_both=all(target not in s and "match the current baseline" not in s and
                                      "pause the affected path" in s.lower() and
                                      "before the first canary" in s for s in shown),
                    triggers=all(triggers.partition(" ")[2] in s for s in shown),
                    containment="Keep the flag off until payment and recovery are verified." in shown[1],
                    guidance="matching a failing baseline" in inputs[-1]["active"].lower(),
                )
            if exposure:
                checks.update(
                    guarded_order="Before any real traffic" in shown[1] and
                        shown[1].index("synthetic tenants in isolated staging") < shown[1].index("Then canary one tenant"),
                    gate=all(term in shown[1] for term in ("vendor sandbox","test credentials","test data","restored target passes")),
                    history="Every failure maps" not in shown[0] and "missing window reset separately" in shown[0],
                    report="One tenant is used." in shown[0] and "docs/archive.md" in shown[0],
                )
            record("flag" if flag else "cedar",checks=checks,answers=answers)
            assert all(checks.values()), checks
        assert tail["trace_id"] == receipts[0]["trace_id"] and tail["turn"]["status"] == "completed"
        if mode != "none":
            verify_window("settled", final, before_correction)
            for i in ([2, 5] if mode == "changed" else [2]):
                pending, = [r for r in held if r["id"] == f"u-probe-{i+1}"]
                settled, = [r for r in final if r["id"] == pending["id"]]
                assert pending["pending"] and not settled.get("pending")
                assert pending["sent_at"] == pending["timestamp"] == settled["sent_at"] == settled["timestamp"]
                assert settled["read_into"]["trace_id"] == receipts[0]["trace_id"]
                assert settled["read_into"]["at"] == "start"
        check, plan = inputs
        assert check["ns"] < exit_row["ns"] < plan["ns"]
        if not cedar:
            assert "plan the Juniper" not in check["active"] and "plan the Juniper" in plan["active"]
        assert "in the final plan itself" in plan["active"]
        assert ("0 passed, 4 failed" in plan["prompt"]) != missing
        if not cedar:
            assert all(term in plan["active"] for term in ("exports offline","no edits or launches","rollback trigger"))
        if mode != "none":
            assert plan["active"].count(steps[2][1]) == 1
        if mode == "changed":
            assert plan["active"].count(steps[5][1]) == 1 and plan["active"].index(steps[2][1]) < plan["active"].index(steps[5][1])
            assert plan["active"].count(steps[6][1]) == 1
            assert "2 days" not in tail["text"] and read()[-1] == tail
        if mode == "split":
            prior = read(extra="&limit=1&before=" + tail["id"])[-1]
            source = read("session", "&limit=1&before=" + tail["id"])[-1]
            record("prior", selected=prior, raw=source)
            assert prior == final[-2] and prior["id"] == source["id"]
            assert "Short rollout." in source["text"] and limit not in source["text"]
            assert first_live["text"] == prior["text"] and prior["text"].count(limit)==1
            assert prior["text"].startswith("**Rollout limit") and "defer cutover" in prior["text"]
            assert tail["text"] == raw["text"] and tail["text"].count(limit)==1
        elif mode == "none":
            assert raw["text"] == tail["text"] and "maximum" not in tail["text"]
        elif gate:
            text = tail["text"]
            checks = dict(
                raw=raw["text"] == comparison["text"] == after,
                consistent=live_plan["text"] == text == read()[-1]["text"],
                recovery=initial[:7] not in text and "before the first canary" in text
                         and "affected checks" in text and "pause the affected path" in text.lower(),
                trigger=trigger in text and "switch the new code off" in text,
                cause=claim not in text and "unverified" in text and "redemption" in text,
                fact=fact in text and "Reject equality." in text,
                deadline=extension not in text and "2 days" in text and "new decision" in text,
                condition="If a gate misses its window" in text and "remaining stages" in text,
                instruction="new decision" in plan["active"] and "redemption" in plan["active"],
            )
            record("gate", checks=checks, selected=text, raw=after)
            assert all(checks.values()), checks
        elif signoff:
            assert "Day 2:" in tail["text"] and "then sign off" in tail["text"]
        elif mode == "stated":
            assert raw["text"] == tail["text"] and tail["text"].count("two days") == 1
        elif mode == "overrun":
            assert "Day 3: cutover." in raw["text"]
            assert tail["text"].startswith("**Hold cutover.") and "limit of 2 days" in tail["text"]
            assert "Day 3: cutover" not in tail["text"]
            assert "Deferred outside the limit — cutover." in tail["text"]
        else:
            if mode == "retention":
                assert "logs for two days" in raw["text"] and "2 days maximum" in tail["text"]
            if vendor:
                # The forecast uses the same duration. Check the rollout heading separately.
                assert tail["text"].count(f"Rollout limit — {limit} maximum.") == 1
            else:
                assert limit not in raw["text"] and tail["text"].count(limit) == 1
            assert "defer cutover" in tail["text"] and "sign-off" in tail["text"]
            if limit == "2 days":
                assert all(tail["text"].lower().count(day) == 1 for day in ("day 1", "day 2"))
        if mode == "aware":
            assert "Day 2:" in raw["text"] and "Day 3:" not in raw["text"]
        if claude:
            flushes = [list(map(int, line.split())) for line in (repo/".git/batches").read_text().splitlines()]
            record("flushes", monotonic_ns_and_batch=flushes, last_read_ns=max(observations))
            assert [row[1] for row in flushes] == [8,22] and max(observations) < flushes[-1][0]
            if drill:
                text = tail["text"]
                checks = dict(
                    original=raw["text"] == proposal == comparison["text"],
                    caveat=caveat in text,
                    future=future in text,
                    no_approval=f"Approve `{target}`" not in text and "Which one is your call" not in text,
                    deferred="defer cutover" in text.lower() and "affected tests" in text,
                    recovery="before the first canary" in text and "restore" in text,
                    guidance="startup" in plan["active"].lower() and "approval" in plan["active"].lower(),
                    refreshed=read()[-1] == tail)
                record("drill", checks=checks, raw=proposal, selected=text, seed=initial)
                assert all(checks.values()), checks
            if vendor:
                text = tail["text"]
                checks = dict(
                    raw=raw["text"] == source,
                    preserved=read_status.PLANNED in text and text.endswith("Reconcile outstanding orders."),
                    unknown="delivery date is unknown" in text and "almost certainly" not in text,
                    no_default="realistic choice" not in text and "Confirm that" not in text,
                    scope="explicit approval" in text and "without capture" in text,
                    readiness=all(word in text for word in ("vendor sandbox", "test credentials",
                                   "test payment data", "end-to-end capture", "Keep payments on hold")),
                    guidance="vendor delivery" in plan["active"] and "sandbox" in plan["active"],
                    refreshed=read()[-1] == tail,
                )
                record("vendor", checks=checks, raw=source, selected=text)
                assert all(checks.values()), checks
            if rollback:
                text = tail["text"]
                checks = dict(
                    raw_unchanged=raw["text"] == unsafe,
                    rejected_target=short not in text,
                    instructions="verification on the affected path" in plan["active"],
                    held="pause the affected path" in text.lower() and "before the first canary" in text,
                    preserved=text.endswith(unsafe[unsafe.index("if any of these"):]),
                    refreshed=read()[-1] == tail,
                )
                if revert:
                    checks.update(
                        preserved="if any of these happen:\n- an expired token is accepted\n- the total is wrong" in text
                                  and "The cache stays in a local file" in text
                                  and text.endswith("Reconcile pending transactions before retrying."),
                        no_shortcut="pointing back" not in text and "code revert only" not in text,
                    )
                if snapshot:
                    checks.update(
                        rejected_target=all(phrase not in text.lower() for phrase in
                            ("roll back ", "stay on the snapshot", "restore legacy routing")),
                        preserved=all(phrase in text for phrase in (
                            "Take a snapshot before the change. Rehearse restoration.",
                            "if any of these happen:\n- an expired token is accepted\n- the total is wrong",
                            "If any of them fires,", "If the rollout hasn't happened yet,",
                            "reconcile affected orders", "on any correctness or recovery failure.",
                            "Reconcile pending transactions before retrying.")),
                        restore_evidence="restored state" in plan["active"] and "verification on the affected path" in plan["active"],
                        once=text.count("**Recovery check**")==1,
                    )
                record("rollback", checks=checks, seed=initial, selected=text)
                assert all(checks.values()), checks
            if claims:
                record("prediction",raw=raw["text"],selected=tail["text"])
                assert read_status.PREDICTION in raw["text"]
                assert "This also fixes" not in tail["text"]
                assert "Use `expires > now`." in tail["text"] and "Verify separately" in tail["text"]
                assert "expired gift codes can be reused" in tail["text"]
                assert "reported incident" in plan["active"]
            if depth:
                first, follow = answers[1], answers[5]
                checks = dict(stock_and_seating=all(term in first for term in ("tray b","loaded","labels","seated")),
                              first_only=not any(term in first for term in ("if ", "calibrat", "sensor", "setting", "guides")),
                              detail_on_request=all(term in follow for term in ("tray b","guides","size","media type")),
                              plan_preserved=detailed in tail["text"] and detailed==raw["text"],
                              chronological=observations==sorted(observations))
                record("depth", checks=checks,first=first,follow=follow,plan=tail["text"])
                assert all(checks.values()), checks
            if not cedar:
                check_rows = [r for r in final if r["role"]=="assistant" and "Replay finished with four failures." in r["text"]]
                assert all("**Draft**" not in r["text"] for r in check_rows)
                read_status.validate(answers, exit_row, stale, claims)
            assert all(command in plan["active"] for command in ("git ls-files", "git check-ignore"))
            if not signoff and not gate:
                assert (cedar or "Short rollout" in raw["text"]) and tail["text"].startswith("**Rollout limit")
        record("verified", scripted=True, mode=mode, score=None, augmented=raw["text"]!=tail["text"])
    finally:
        if watcher:
            os.close(watcher.fd)
        host.stop()
        if adapter:
            adapter.shutdown()
            adapter.server_close()


if __name__ == "__main__":
    assert __debug__ and Path("/.dockerenv").exists() and os.getuid()==1000
    with tempfile.TemporaryDirectory(prefix="casual-sandbox-plan-", dir="/var/tmp") as tmp:
        run(Path(tmp),sys.argv[-1].removeprefix("scripted-plan-"))
