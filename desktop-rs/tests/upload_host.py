"""Composer upload fixture with independently negotiated preview support."""
import json
import os
import threading
from urllib.parse import urlparse

import fake_host as host


NAME = "u-0123456789abcdef01234567-desktop.png"
PATH = f"/upload-image/rachel/{NAME}"


class SplitServer(host.Server):
    """Same session, message id and file path. Each owner has a different PNG."""

    def __init__(self, *args):
        super().__init__(*args)
        peer = host.server_id == "fake-host-2"
        self.previews = "unadvertised" if peer else "1"
        host.events_release.clear()
        agent = next(item for item in host.agents if item["session"] == "rachel")
        agent.pop("moved", None)
        agent.update(persona="Peer Rachel" if peer else "Rachel", head_revision=1)
        caption = "Peer drawing" if peer else "Primary drawing"
        host.turns["rachel"] = [
            {"id": "same-image", "role": "user", "revision": 1,
             "timestamp": "2026-09-29T10:00:00Z",
             "text": f"{caption} /srv/data/uploads/rachel/{NAME}"}
        ]
        if peer:
            host.upload_images[PATH] = host.solid_png(640, 360, (183, 106, 40, 255))
        else:
            host.upload_images[PATH] = host.solid_png(480, 270, (23, 124, 118, 255))


class UploadHost(host.Handler):
    def reply(self, status, body):
        if status == 200 and urlparse(self.path).path == "/server-info":
            if self.server.previews == "legacy":
                body["contract"]["host"] = 253
            else:
                # Even a new contract can omit the runtime capability.
                body["contract"]["features"]["upload_image"] = 254
                if self.server.previews == "1":
                    body["capabilities"]["features"].append("upload_image")
            # The body already reflects the old offer. Let a new stream
            # ask for an independent response while this one is delayed.
            if getattr(self.server, "capture_offer", False):
                self.server.capture_offer = False
                host.record({"method": "CAPTURED", "path": "/server-info"})
                if not self.server.release_offer.wait(30):
                    return super().reply(503, {"error": "held upload offer"})
                try:
                    return super().reply(status, body)
                finally:
                    host.record({"method": "RELEASED", "path": "/server-info"})
        return super().reply(status, body)

    def reply_bytes(self, status, data, content_type):
        # Let the normal handler record and authenticate all GETs, even
        # ones that a client without preview support should never send.
        if urlparse(self.path).path.startswith("/upload-image/") and self.server.previews != "1":
            return self.reply(404, {"error": "unknown endpoint"})
        return super().reply_bytes(status, data, content_type)

    def do_POST(self):
        path = urlparse(self.path).path
        if path not in ("/__control/upload-preview", "/__control/capture-offer"):
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if path == "/__control/capture-offer":
            if body["hold"]:
                self.server.release_offer = threading.Event()
                self.server.capture_offer = True
            else:
                self.server.release_offer.set()
            return self.reply(200, {"ok": True})
        off = "unadvertised" if isinstance(self.server, SplitServer) else "legacy"
        self.server.previews = "1" if body["on"] else off
        return self.reply(200, {"ok": True})


if __name__ == "__main__":
    host.Handler = UploadHost
    mode = os.environ.get("CLARP_TEST_UPLOAD_IMAGE")
    if mode == "handshake":
        host.Server = SplitServer
    else:
        host.Server.previews = mode or "legacy"
        if mode is None:  # Engine fixture, without a composer.
            host.upload_images[PATH] = host.MEDIA_PNG
    host.main()
