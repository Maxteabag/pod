"""Exercise the launchd handoff in isolation, with a real loopback port."""
from pathlib import Path
import socket
import subprocess
import tempfile
import threading


SOURCE = (Path(__file__).resolve().parents[1] / "install-host").read_text()


def handoff(port, fault="", upgrade=True):
    port_free = SOURCE[SOURCE.index("port_free() {"):SOURCE.index("# Waits until the run")]
    # Shorten only the busy-port deadline. The probe still has to bind the real port.
    port_free = port_free.replace("monotonic() + 30", "monotonic() + 1")
    restart = SOURCE[SOURCE.index('    previous_plist=""'):SOURCE.index('\n    next_steps\n', SOURCE.index('    previous_plist=""')) + 1]
    script = """
set -eu
units=$PWD
share=$PWD
start=1
files_only=0
launchd_label=test
launchd_plist="$units/test.plist"
port=$1
fault=$2
listen=127.0.0.1:$port
token=test
version=unknown
id() { echo 123; }
sleep() { :; }
host_started() { [ "$fault" != readiness ] && echo ready; }
launchctl() {
    echo "$*" >> calls
    case "$1" in
        print) [ "$fault" = readiness ] && [ -f loaded ] ;;
        bootstrap)
            if [ "$(cat "$3")" = previous ]; then
                echo recovery >> calls
                [ "$fault" != recovery ] && [ "$fault" != readiness ]
            else
                case "$fault" in bootstrap|recovery) return 5 ;; esac
                python3 -c 'import socket,sys; socket.socket().bind(("127.0.0.1", int(sys.argv[1])))' "$port" || return 1
                touch loaded
            fi ;;
    esac
}
"""
    with tempfile.TemporaryDirectory() as folder:
        units = Path(folder)
        plist = units / "test.plist"
        if upgrade:
            plist.write_text("previous")
        (units / "test.plist.new").write_text("replacement")
        result = subprocess.run(
            ["bash", "-c", script + port_free + restart, "handoff", str(port), fault],
            env={"PATH": "/usr/bin:/bin"}, text=True, capture_output=True, timeout=8, cwd=units,
        )
        assert not list(units.glob(".clarp-host.previous.*"))
        return result, (units / "calls").read_text(), plist.read_text()


def test_launchd_waits_for_the_credential_drain():
    assert "<key>ExitTimeOut</key>\n    <integer>95</integer>" in SOURCE
    assert '[ "$tries" -lt 380 ]' in SOURCE


def test_an_unmanaged_listener_is_not_mistaken_for_a_successful_upgrade():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        result, calls, plist = handoff(listener.getsockname()[1])
    assert result.returncode == 1
    assert "outside launchd" in result.stderr
    assert calls.count("bootstrap") == 1 and "recovery" in calls
    assert "kickstart gui/123/test" in calls
    assert plist == "previous"


def test_bootstrap_waits_for_the_old_host_to_release_its_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        port = listener.getsockname()[1]
        release = threading.Timer(0.3, listener.close)
        release.start()
        try:
            result, calls, plist = handoff(port)
        finally:
            release.join()
    assert result.returncode == 0, result.stderr
    assert calls.count("bootstrap") == 1
    assert "kickstart -k" not in calls and "recovery" not in calls
    assert plist == "replacement"


def test_exhausted_bootstrap_retries_restore_previous_plist_and_keep_failure():
    result, calls, plist = handoff(0, "bootstrap")
    assert result.returncode == 5, result.stderr
    assert calls.count("bootstrap") == 8 and calls.count("recovery") == 1
    assert "kickstart gui/123/test" in calls
    assert plist == "previous"


def test_failed_recovery_is_visible_and_preserves_original_exit_status():
    result, calls, _ = handoff(0, "recovery")
    assert result.returncode == 5
    assert "recovery bootstrap failed" in result.stderr
    assert "kickstart" not in calls


def test_failed_readiness_recovers_without_killing_an_already_registered_job():
    result, calls, plist = handoff(0, "readiness")
    assert result.returncode == 1, result.stderr
    assert calls.count("recovery") == 1
    assert calls.split("recovery")[1].splitlines()[1:] == ["print gui/123/test", "kickstart gui/123/test"]
    assert plist == "previous"


def test_fresh_install_has_no_previous_job_to_restore():
    result, calls, plist = handoff(0, "bootstrap", upgrade=False)
    assert result.returncode == 5
    assert "recovery" not in calls
    assert plist == "replacement"


def test_unit_option_reads_quoted_path_from_execstart_only():
    function = SOURCE[SOURCE.index("unit_option() {"):SOURCE.index("# The world an agent")]
    with tempfile.TemporaryDirectory() as folder:
        unit = Path(folder) / "unit"
        unit.write_text('Environment=other --whisper-python "ignored"\n'
                        'ExecStart=/host --whisper-python "/opt/My Tools/python" --name "Pod"\n')
        result = subprocess.run(
            ["bash", "-ec", function + 'own_unit=unit; unit_option --missing; unit_option --whisper-python'],
            env={"PATH": "/usr/bin:/bin"}, cwd=folder, capture_output=True, text=True, check=True,
        )
        assert result.stdout == "/opt/My Tools/python\n"
