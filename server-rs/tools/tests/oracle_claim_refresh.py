"""Run with oracle_live_loopback.py in an isolated loopback-only network."""
from concurrent.futures import ThreadPoolExecutor
from threading import Event
from unittest.mock import patch

import oracle_live_loopback as live
from audio_central_loopback import STATUS


class HeldUsage(live.Proxy):
    def dispatch(self):
        if self.path != "/v1/usage":
            return super().dispatch()
        f = self.server
        assert self.headers.get_all("Authorization") == ["Bearer " + f.credential]
        f.reading.set()
        assert f.release.wait(20), "usage request was not released"
        # The client need not read a rejected status body or reuse the connection.
        return self.reply(f.status_code, {"charactersCommitted": 0, "charactersReserved": 0},
                          Connection="close")


def during_refresh(status):
    with patch.object(live, "Proxy", HeldUsage), live.launch() as (host, f):
        f.reading, f.release, f.status_code = Event(), Event(), status
        live.claim(host, f)
        live.select(host, "audio-central")
        with ThreadPoolExecutor(max_workers=1) as pool:
            refresh = pool.submit(host.request, STATUS)
            try:
                assert f.reading.wait(5), "no usage refresh"
                assert host.request("/oracle/status")["v2"]["available"]
                # Waiting until the usage reply would hide a blocked Live setup.
                with live.dial(host, f) as phone:
                    assert f.dials == 1 and not refresh.done()
                    f.release.set()
                    result = refresh.result(timeout=5)
                    if status == 401:
                        assert not result["configured"] and result["error"] == "audio_central_revoked"
                        assert phone.expect("error")["error"]["message"] == "Oracle v2 disconnected"
                    else:
                        assert result["configured"]
                        assert result["error"] == (None if status == 200 else "audio_central_unavailable")
                        phone.send({"type": "session.input_text.append", "text": "hello"})
                        assert phone.expect("session.output_audio.delta")["delta"] == live.encoded(live.TONE)
                        phone.send({"type": "session.close"})
                        phone.expect("session.closed")
                    assert f.closed.wait(3)
            finally:
                f.release.set()
        if status == 401:
            assert "gemini" not in host.request(live.PICKER)["available"]
        assert f.dials == 1
    print("PASS Oracle during subscription refresh", status)


def replace_while_reading():
    with patch.object(live, "Proxy", HeldUsage), live.launch() as (host, f):
        f.reading, f.release, f.status_code = Event(), Event(), 401
        live.claim(host, f)
        with ThreadPoolExecutor(max_workers=2) as pool:
            refresh = pool.submit(host.request, STATUS)
            try:
                assert f.reading.wait(5)
                f.code, f.credential = live.CODE[:-1] + "f", live.NEXT
                replacement = pool.submit(live.claim, host, f)
                replacement.result(timeout=5)
            finally:
                f.release.set()
            status = refresh.result(timeout=5)
            assert status["configured"] and status["error"] is None
        f.expected = live.NEXT
        live.select(host, "audio-central")
        with live.dial(host, f) as phone:
            phone.send({"type": "session.close"})
            phone.expect("session.closed")
            assert f.closed.wait(3)
        assert f.dials == 1
    print("PASS late usage denial cannot revoke the new claim")


if __name__ == "__main__":
    for response in (200, 503, 401):
        during_refresh(response)
    replace_while_reading()
