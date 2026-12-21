"""Small authenticated Uploads directory for the native headless check."""
from urllib.parse import urlparse

import fake_host as host


def upload(key, session, name, kind, *, agent_name=None):
    stored = f"u-0123456789abcdef01234567-{name}"
    return dict(id=key, session=session, agent_name=agent_name or session.title(), filename=name,
                kind=kind, size_bytes=4, stored_name=stored, url=f"/uploads/{key}/content",
                path=f"/srv/data/uploads/{session}/{stored}")


files = [upload("a", "anna", "Interview.m4a", "audio"),
         upload("b", "rachel", "Report.pdf", "document", agent_name="Field Team")]


class Uploads(host.Handler):
    def reply(self, status, body):
        if status == 200 and urlparse(self.path).path == "/server-info":
            body["capabilities"]["features"].append("uploads_library")
        return super().reply(status, body)

    def do_GET(self):
        path = urlparse(self.path).path
        if path not in ("/uploads", "/uploads/a/content"):
            return super().do_GET()
        host.record({"method": "GET", "path": path})
        if not self.authorized():
            return self.reply(401, {})
        if path.endswith("/content"):
            return self.reply_bytes(200, b"test", "audio/mp4")
        return self.reply(200, dict(uploads=files, total=len(files),
                                    total_bytes=4 * len(files), sessions=[]))

    def do_DELETE(self):
        if self.path != "/uploads/a":
            return super().do_DELETE()
        host.record({"method": "DELETE", "path": self.path})
        if not self.authorized():
            return self.reply(401, {})
        files[:] = [row for row in files if row["id"] != "a"]
        return self.reply(200, dict(ok=True, id="a", freed_bytes=4))


if __name__ == "__main__":
    host.Handler = Uploads
    host.main()
