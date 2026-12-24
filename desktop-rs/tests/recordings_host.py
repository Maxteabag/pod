"""Recording fixture retains the Host across two Desktop processes."""
import hashlib
import json
import re
from urllib.parse import parse_qs, urlparse

import fake_host as host


class RecordingsHost(host.Handler):
    def reply(self, status, body):
        if self.path == "/server-info" and status == 200:
            body["contract"] = {"host": 277}
            body["capabilities"]["features"].extend(["recordings", "chunked_uploads"])
        super().reply(status, body)

    def do_GET(self):
        url = urlparse(self.path)
        if not url.path.startswith("/recordings"):
            return super().do_GET()
        assert self.authorized()
        host.record({"method": "GET", "path": url.path, "query": url.query})
        if url.path == "/recordings":
            query = parse_qs(url.query).get("q", [""])[0]
            def matches(item):
                values = [item.get(k, "") for k in ("title", "notes", "filename")]
                return any(query.lower() in v.lower() for v in values + item.get("tags", []))
            rows = [item for item in self.server.clips if matches(item)]
            return self.reply(200, {"recordings": rows})
        if url.path == "/recordings/rec_1/audio":
            return self.reply_range(self.server.audio, "audio/wav")
        return self.reply(404, {})

    def do_PUT(self):
        if self.path != "/upload/chunked/clip":
            return super().do_PUT()
        assert self.authorized()
        assert int(self.headers["X-Chunk-Offset"]) == len(self.server.large)
        self.server.large.extend(self.rfile.read(int(self.headers["Content-Length"])))
        return self.reply(200, {"received_bytes": len(self.server.large)})

    def do_POST(self):
        if self.path != "/recordings" and not self.path.startswith("/upload/chunked/"):
            return super().do_POST()
        assert self.authorized()
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/upload/chunked/start":
            self.server.upload = json.loads(data)
            assert self.server.upload["total_size"] > 16 * 1024 * 1024
            return self.reply(200, {"chunk_upload_id": "clip"})
        if self.path == "/upload/chunked/clip/finish":
            assert len(self.server.large) == self.server.upload["total_size"]
            assert hashlib.sha256(self.server.large).hexdigest() == json.loads(data)["sha256"]
            return self.reply(200, {"path": "/uploads/clip.wav"})
        if self.headers["Content-Type"] == "audio/wav":
            assert data.startswith(b"RIFF") and len(data) == 32044
            assert self.headers["X-Recording-Duration-Ms"] == "1000"
            assert self.headers["X-Recording-Auto-Transcribe"] == "false"
            # The word before the time is in the app's language.
            assert re.fullmatch(r"\S.* \d{4}-\d\d-\d\d \d\d-\d\d-\d\d\.wav", self.headers["X-Filename"])
            key = self.headers["X-Upload-Id"]
            if not self.server.key:
                self.server.key = key
                self.server.audio = data
                return self.reply(503, {"error": "offline"})
            assert key == self.server.key and data == self.server.audio
            # A fixed March date exercises localized month names after retry.
            item = dict(id="rec_1", title="Dawn", filename="dawn.wav",
                        recorded_at_ms=1773742920000,
                        duration_ms=1000, file_path="/recordings/dawn.wav",
                        notes="", tags=[])
        else:
            assert json.loads(data)["upload_id"] == self.server.upload["upload_id"]
            assert json.loads(data)["auto_transcribe"] is False
            # Exercise a minimal listing with no timestamp or duration metadata.
            item = dict(id="rec_2", title="Long take")
        self.server.clips.append(item)
        return self.reply(201, item)

    def do_PATCH(self):
        if self.path != "/recordings/rec_1":
            return super().do_PATCH()
        assert self.authorized()
        self.server.clips[0].update(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        return self.reply(200, self.server.clips[0])

    def do_DELETE(self):
        assert self.authorized() and self.path == "/recordings/rec_1"
        host.record({"method": "DELETE", "path": self.path})
        self.server.clips.pop(0)
        return self.reply(200, {"ok": True})


if __name__ == "__main__":
    host.Handler = RecordingsHost
    host.Server.clips = []
    host.Server.key = None
    host.Server.large = bytearray()
    host.main()
