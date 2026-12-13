"""Synthetic loopback routing catalog and live selections for the Slint check."""
import fake_host as host
from model_host import ModelHandler

tiers = [
    {"id": "desk", "label": "Atelier", "default": True, "description": "Hidden detail"},
    {"id": "research", "label": "Nordlys", "supports_effort": True,
     "supported_efforts": ["low", "medium", "high"], "default_effort": "medium"},
    {"id": "quiet", "label": "Côte sud", "supports_effort": False, "supported_efforts": ["high"]},
]


class TierHandler(ModelHandler):
    def reply(self, status, body):
        if self.path == "/server-info" and status == 200:
            body.update(host_mode="managed", routing_profiles=tiers)
            body["capabilities"]["features"].extend(["host_mode_managed", "agent_backend_transit"])
        return super().reply(status, body)


if __name__ == "__main__":
    host.Handler = TierHandler
    host.model_options = {"providers": {"gateway": {"label": "Pod Gateway", "models": tiers}}}
    host.agents[0].update(backend="gateway", model="desk", model_label="Atelier bleu",
                          status_text="Gateway · desk", effort="high")
    host.agents[1].update(backend="gateway", model="missing-id", model_label="Pod Gateway",
                          status_text="Working · Managed_Gateway · private/retired · high")
    host.main()
