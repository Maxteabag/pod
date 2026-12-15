"""Hold a queued edit while the interactive dialog receives a stale snapshot."""
import fake_host as host


class QueueHandler(host.Handler):
    def do_PUT(self):
        if self.path.startswith("/turn-queue/"):
            host.hold_native_reply("queue-save", self.path)
        super().do_PUT()


if __name__ == "__main__":
    host.Handler = QueueHandler
    host.main()
