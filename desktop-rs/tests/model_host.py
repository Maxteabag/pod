"""Loopback Host that applies catalog selections to the next roster snapshot."""
import json
from urllib.parse import urlparse

import fake_host as host


class ModelHandler(host.Handler):
    def do_POST(self):
        path = urlparse(self.path).path
        if path != "/agent-llm":
            return super().do_POST()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        host.record({"method": "POST", "path": path, "body": body})
        if not self.authorized():
            return self.reply(401, {})
        with host.state_lock:
            agent = next((a for a in host.agents if a["session"] == body.get("session")), None)
            providers = host.model_options.get("providers", {})
            models = providers.get(agent["backend"], {}).get("models", []) if agent else []
            accepted = agent is not None and any(m["id"] == body.get("model") for m in models)
            if accepted:
                agent.update(model=body["model"], effort=body["effort"])
                agent.pop("model_label", None)
        if accepted:
            return self.reply(200, {"ok": True})
        return self.reply(400, {"error": "unknown agent or model"})


if __name__ == "__main__":
    # Dense renders exercise real portrait sampling. Leave the solid
    # calibration patch in the base Host for exact clipping measurements.
    host.AVATAR_PNG = (host.AVATAR_DIR / "rachel.png").read_bytes()
    host.Handler = ModelHandler
    host.main()
