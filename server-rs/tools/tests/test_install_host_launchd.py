"""Exercise the launchd handoff in isolation, with a real occupied loopback port."""
from pathlib import Path
import socket
import subprocess
import threading


def handoff(listener):
    source = (Path(__file__).resolve().parents[1] / "install-host").read_text()
    port_free = source[source.index("port_free() {"):source.index("# Waits until the run")]
    # Shorten only the busy-port deadline. The probe still has to bind the real port.
    port_free = port_free.replace("monotonic() + 30", "monotonic() + 1")
    restart = source[source.index("        # launchctl bootout"):source.index('        if run="$(host_started')]
    script = """
set -eu
uid=123
launchd_label=test
launchd_plist=test.plist
port=$1
listen=127.0.0.1:$port
launchctl() {
    echo "$*"
    case "$1" in
        print) return 1 ;;
        bootstrap) python3 -c 'import socket,sys; socket.socket().bind(("127.0.0.1", int(sys.argv[1])))' "$port" ;;
    esac
}
"""
    return subprocess.run(
        ["bash", "-c", script + port_free + restart, "handoff", str(listener.getsockname()[1])],
        env={"PATH": "/usr/bin:/bin"}, text=True, capture_output=True, timeout=8,
    )


def test_an_unmanaged_listener_is_not_mistaken_for_a_successful_upgrade():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        result = handoff(listener)
    assert result.returncode != 0
    assert "outside launchd" in result.stderr
    assert "bootstrap" not in result.stdout


def test_bootstrap_waits_for_the_old_host_to_release_its_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        release = threading.Timer(0.3, listener.close)
        release.start()
        try:
            result = handoff(listener)
        finally:
            release.join()
    assert result.returncode == 0, result.stderr
    assert result.stdout.count("bootstrap") == 1
    assert "kickstart -k" not in result.stdout
