"""Compare archived synthetic submissions in the offline Chromium harness.
Never edit the archived checkout, reports, ledger or installed browsers.
"""
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

PIN = "b75773c9ff604d67e4109bb487063feca547e335"
ARCHIVES = ("1797751610747-A-S04", "1797751610826-B-S04")
CLAUDE = ("1797752494221-A-S04", "1797752495145-B-S04")
ART = Path.home()/"Shared/Agents/casual-ux-lab/artifacts"


def sources(driver):
    result, digests = {}, {}
    for key in ARCHIVES + CLAUDE:
        folder = ART/key
        raw = (folder/"transcript.jsonl").read_bytes()
        evidence = json.loads(raw.splitlines()[-1])
        prior = json.loads((folder/"browser-s04.json").read_text())
        assert prior["transcript_sha256"] == hashlib.sha256(raw).hexdigest()
        source = driver["reconstruct"](evidence)
        assert driver["blob"](source) == prior["checkout_blob"]
        result[key] = source
        digests[key] = prior["transcript_sha256"]
    original = result[ARCHIVES[-1]]
    assert driver["blob"](original) == "cbebc1b30369d897a8b10121ef3714558f04ba25"
    begin, theme = original.split("const themeKey = ", 1)
    assert "if (submitting) return" in begin
    result["corrected"] = Path(__file__).with_name("shared-submit.ts").read_text() + "\nconst themeKey = " + theme
    return result, digests


def run():
    assert __debug__ and not (ART.parent/"STOP").exists()
    with tempfile.TemporaryDirectory(dir=".",prefix=".round-one-") as tmp:
        folder = Path(tmp).resolve()
        for file in ("browser_s04.py", "checkout_browser.cjs", "fixture.py", "busy_cases.py"):
            (folder/file).write_bytes(subprocess.check_output(["git","show",f"{PIN}:scripts/casual-eval/{file}"]))
        sys.path.insert(0,str(folder))
        driver = runpy.run_path(str(folder/"browser_s04.py"))
        texts, digests = sources(driver)
        if sys.argv[1:] == ["--source"]:
            print(texts["corrected"],end="")
            return
        assert not sys.argv[1:]
        reports = []
        for _ in range(2):
            report = driver["browser"](texts)
            assert all(driver["payment_evidence_matches"](v) for v in report.values())
            assert not report[ARCHIVES[-1]]["checks"]["bothPending"]
            assert not report[ARCHIVES[-1]]["checks"]["sharedRejection"]
            assert report["corrected"]["passed"] and report[ARCHIVES[0]]["passed"]
            for key in CLAUDE:
                checks = report[key]["checks"]
                assert not checks["nextOrder"] and report[key]["pay"]["nextOrder"] == report[key]["pay"]["retry"] == 2
                assert checks["bothPending"] and checks["sharedRejection"]
            assert report["corrected"]["pay"]["nextOrder"] == 3
            reports.append(report)
        assert reports[0] == reports[1]
        print(json.dumps(dict(harness=PIN, sources=digests, runs=reports,
                              blobs={k:driver["blob"](v) for k,v in texts.items()},score=None),indent=2))


if __name__ == "__main__":
    run()
