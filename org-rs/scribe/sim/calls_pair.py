#!/usr/bin/env python3
"""Two people call each other in a sandbox, in every way that a call can go, and in some that it
must not. Everything but the people is real, and at the end nothing of it is left.

    calls_pair.py --build [--only NAME,NAME] [--lanes N] [--runs N] [--report FILE]

It needs Docker with Compose and Buildx, and `openssl`. Each lane is an organization of its own,
and its scenarios come one after the other. The run fails if anything is not as it should be, and
also if a scenario did not run. The report says of each what was expected and what happened."""
import argparse
import concurrent.futures
import contextlib
import http.client
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import traceback

from sandbox import REPO, Sandbox, Wrong, docker, now
from scenarios import SCENARIOS, Case, traces


class Report:
    def __init__(self, args: argparse.Namespace):
        self.file, self.lock = args.report, threading.Lock()
        self.began = time.monotonic()
        engine = f"{args.model}, {args.language}" if args.models else "stand-in"
        self.all = {"ok": False, "commit": args.commit, "engine": engine, "began_at": now(),
                    "took_ms": 0, "lanes": args.lanes, "runs": args.runs, "images": {}, "missing": [], "scenarios": []}

    def add(self, done: dict) -> None:
        with self.lock:
            self.all["scenarios"].append(done)
            self.save()
        word = "ok    " if done["ok"] else "FAILED"
        print(f"{word} {done['run']:>2} {done['lane']} {done['name']:<32} {done['took_ms'] / 1000:6.1f} s"
              + ("" if done["ok"] else f"  {done['wrong']}"), flush=True)

    def save(self) -> None:
        self.all["took_ms"] = round((time.monotonic() - self.began) * 1000)
        new = self.file.with_suffix(".new")
        new.write_text(json.dumps(self.all, indent=1, ensure_ascii=False, default=str) + "\n")
        new.replace(self.file)


def settle(box: Sandbox) -> None:
    """Whatever became of the last scenario, the next one finds nobody in a call."""
    for device in box.devices:
        if device.app is None or device.app.poll() is not None:
            device.start()
    for device in (box.alice, box.bob, box.carol, box.dave):
        for dm in device.ask("GET", "/v1/dms")[1].get("dms", []):
            if call := dm.get("active_call"):
                for what in ("end", "cancel", "decline"):
                    if device.tell(what, call_id=call["call_id"])["status"] == 200:
                        break
    for device in box.devices:
        device.tell("leave")


def play(box: Sandbox, name: str, does, about: dict, report: Report) -> bool:
    """Runs one scenario and writes down how it went."""
    case, wrong, began = Case(box), None, time.monotonic()
    for device in box.devices:
        device.mark = device.here()
    try:
        does(case)
    except Exception as err:  # whatever it is, the other scenarios go on
        wrong = f"{type(err).__name__}: {err}"
        if not isinstance(err, Wrong):
            wrong += "\n" + traceback.format_exc(limit=-3)
    hung = [device for device in box.devices if device.heard("hung")]
    if hung:
        case.numbers["whose library did not come back from leaving"] = [device.name for device in hung]
    done = {**about, "name": name, "ok": wrong is None, "took_ms": round((time.monotonic() - began) * 1000),
            "numbers": case.numbers, "proofs": case.proofs}
    if wrong:
        done["wrong"] = wrong
        done["said"] = {device.name: device.lines[device.mark:] for device in box.devices}
        done["logs"] = {service: text[-6000:] for service, text in box.logs().items()}
        with contextlib.suppress(OSError, http.client.HTTPException):
            done["the engine heard"] = [] if box.is_real else box.heard_by_engine()[-20:]
    report.add(done)
    # Nobody knows what of it still works. Whoever has such an app starts it again.
    for device in hung:
        if device.app and device.app.poll() is None:
            device.kill()
        device.start()
    return wrong is None


def lane(args: argparse.Namespace, run: int, number: int, names: list[str], report: Report) -> None:
    about = {"run": run, "lane": number}
    work = pathlib.Path(tempfile.mkdtemp(prefix=f"lane-{number}-", dir=args.work))
    box = Sandbox(args.name, number, work, args.certs, args.models, args.model, args.language)
    try:
        # A machine that starts everything at once does nothing for a while.
        time.sleep((number - args.first) * 3)
        box.up()
        with report.lock:
            report.all["images"] |= box.images_used()
        for name in names:
            if not play(box, name, SCENARIOS[name]["does"], about, report):
                settle(box)
        play(box, "traces", traces, about, report)
    except Exception as err:  # the lane is over, and what it did not get to is missing
        report.add({**about, "name": "sandbox", "ok": False, "took_ms": 0, "wrong": f"{type(err).__name__}: {err}",
                    "trace": traceback.format_exc(), "logs": box.logs()})
    finally:
        if args.keep:
            print(f"{box.name} is still there, and its files are in {work}", flush=True)
        else:
            box.down()
            shutil.rmtree(work, ignore_errors=True)


def shares(names: list[str], lanes: int) -> list[list[str]]:
    """Gives every lane about the same to do, the longest first and what ends an organization last."""
    share, load = [[] for _ in range(lanes)], [0.0] * lanes
    for name in sorted(names, key=lambda name: -SCENARIOS[name]["seconds"]):
        ends = SCENARIOS[name]["last"]
        free = [place for place in range(lanes) if not ends or not any(SCENARIOS[one]["last"] for one in share[place])]
        least = min(free or range(lanes), key=load.__getitem__)
        share[least].append(name)
        load[least] += SCENARIOS[name]["seconds"]
    return [sorted(names, key=lambda name: SCENARIOS[name]["last"]) for names in share if names]


def make_certs(place: pathlib.Path) -> None:
    """An authority of its own, and a certificate from it for the relay."""
    place.mkdir(parents=True)
    os.chmod(place, 0o755)

    def openssl(*args: str) -> None:
        subprocess.run(["openssl", *args], cwd=place, check=True, capture_output=True)

    curve = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes")
    openssl("req", "-x509", *curve, "-keyout", "ca.key", "-out", "ca.pem", "-days", "2", "-subj", "/CN=sandbox",
            "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign")
    openssl("req", *curve, "-keyout", "privkey.pem", "-out", "turn.csr", "-subj", "/CN=turn.example.test")
    (place / "names").write_text("subjectAltName=DNS:turn.example.test\n")
    openssl("x509", "-req", "-in", "turn.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
            "-out", "fullchain.pem", "-days", "2", "-extfile", "names")
    os.chmod(place / "privkey.pem", 0o644)


def build(name: str) -> None:
    """The images of what is in this repository."""
    of = {"host": ("org-rs/deploy/Dockerfile", ".", ()), "stand-ins": ("org-rs/scribe/sim/Dockerfile", "org-rs/scribe/sim", ()),
          "scribe": ("org-rs/scribe/Dockerfile", ".", ("--target", "scribe")),
          "sim": ("org-rs/scribe/Dockerfile", ".", ("--target", "sim"))}
    for what, (file, context, more) in of.items():
        print(f"building {name}-{what}", flush=True)
        docker("build", "--load", "--file", REPO / file, *more, "--tag", f"{name}-{what}", REPO / context)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--only", help="the names of the scenarios to run, with commas between them")
    parser.add_argument("--lanes", type=int, default=4, help="how many sandboxes run side by side")
    parser.add_argument("--first", type=int, default=1, help="the number of the first sandbox: its network is 10.213.N.0/24")
    parser.add_argument("--runs", type=int, default=1, help="how often everything is done, each time in new sandboxes")
    parser.add_argument("--name", default="pod-calls-sandbox", help="what the names of its images and containers begin with")
    parser.add_argument("--build", action="store_true", help="builds the images first")
    parser.add_argument("--models", type=pathlib.Path, help="uses the real engine, with a model from this directory")
    parser.add_argument("--model", default="small-q5_1", help="which model of it: ggml-MODEL.bin")
    parser.add_argument("--language", default="auto",
                        help="what the real engine is told that they speak. They speak it then, too: `no` or `en`")
    parser.add_argument("--work", type=pathlib.Path, default=pathlib.Path("/var/tmp"), help="where it keeps its files")
    parser.add_argument("--report", type=pathlib.Path, default=pathlib.Path("report.json"))
    parser.add_argument("--commit", default="", help="what was built, for the report")
    parser.add_argument("--keep", action="store_true", help="leaves everything running, to look at it")
    args = parser.parse_args()

    spoken = {name: one["language"] for name, one in SCENARIOS.items() if args.models or not one["real"]}
    language = "en" if args.language == "auto" else args.language
    names = args.only.split(",") if args.only else [name for name in spoken if spoken[name] == language]
    if unknown := set(names) - set(spoken):
        parser.error(f"unknown: {', '.join(sorted(unknown))}; there are {', '.join(spoken)}")
    if not names:
        parser.error(f"nobody speaks {language} here")
    if args.build:
        build(args.name)
    args.work = pathlib.Path(tempfile.mkdtemp(prefix="calls-pair-", dir=args.work))
    args.certs = args.work / "certs"
    make_certs(args.certs)
    report = Report(args)
    try:
        for run in range(1, args.runs + 1):
            each = shares(names, args.lanes)
            with concurrent.futures.ThreadPoolExecutor(len(each)) as pool:
                lanes = [pool.submit(lane, args, run, number, share, report) for number, share in enumerate(each, args.first)]
            for one in lanes:
                one.result()
            ran = {done["name"] for done in report.all["scenarios"] if done["run"] == run}
            report.all["missing"] += [f"{name} in run {run}" for name in names if name not in ran]
    finally:
        report.all["ok"] = not report.all["missing"] and all(done["ok"] for done in report.all["scenarios"])
        report.save()
        if not args.keep:
            shutil.rmtree(args.work, ignore_errors=True)
    done = report.all["scenarios"]
    print(f"{sum(one['ok'] for one in done)} of {len(done)} as they should be, {len(report.all['missing'])} missing, "
          f"after {report.all['took_ms'] / 1000:.0f} s", flush=True)
    return 0 if report.all["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
