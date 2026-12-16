"""Composer upload fixture with independently negotiated preview support."""
import json
import os
from urllib.parse import urlparse

import fake_host as host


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
        return super().reply(status, body)

    def reply_bytes(self, status, data, content_type):
        # Let the normal handler record and authenticate all GETs, even
        # ones that a client without preview support should never send.
        if urlparse(self.path).path.startswith("/upload-image/") and self.server.previews != "1":
            return self.reply(404, {"error": "unknown endpoint"})
        return super().reply_bytes(status, data, content_type)

    def do_POST(self):
        if urlparse(self.path).path != "/__control/upload-preview":
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.previews = "1" if body["on"] else "legacy"
        return self.reply(200, {"ok": True})


if __name__ == "__main__":
    host.Handler = UploadHost
    host.Server.previews = os.environ.get("CLARP_TEST_UPLOAD_IMAGE", "legacy")
    host.upload_images["/upload-image/rachel/u-0123456789abcdef01234567-desktop.png"] = host.MEDIA_PNG
    host.main()
