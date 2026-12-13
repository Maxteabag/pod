"""Run a fresh API 34 emulator and paired devices inside a networkless fixture."""

import contextlib
import os
import socket
import subprocess as sp
import sys
import time
from pathlib import Path

# The isolated interpreter ignores user packages and the current directory.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from unread_push_loopback import check, emit, require

ROOT = Path("/tmp/user")
ADB = "/sdk/platform-tools/adb"
EMU = "/sdk/emulator/emulator"
SERIAL = "emulator-5554"
AVD = Path(os.environ["ANDROID_AVD_HOME"])
APK = "/binlab/app-debug.apk"
OUT = Path("/out")
APP = "com.maxteabag.clarp"


def invoke(*args, must=True, timeout=25):
    try:
        result = sp.run(args, stdin=sp.DEVNULL, capture_output=True, check=False, timeout=timeout)
    except sp.TimeoutExpired:
        raise AssertionError("timeout in " + str(args[0])) from None
    if must and result.returncode:
        raise AssertionError(f"{args[0]} exit {result.returncode}")
    return result.stdout


def adb(*args, timeout=25):
    return invoke(ADB, "-s", SERIAL, *args, timeout=timeout)


def alive():
    return invoke(ADB, "-s", SERIAL, "get-state", must=False, timeout=12).strip() == b"device"


def shell(*args):
    require(alive(), "dedicated emulator vanished")
    return adb("shell", *args).decode(errors="replace").strip()


def ready(process, log):
    end = time.monotonic() + 360
    while time.monotonic() < end:
        if process.poll() is not None:
            text = log.read_text(errors="replace")
            print("\n".join(t for t in text.splitlines() if "ERROR" in t or "FATAL" in t)[-900:])
            raise AssertionError(f"emulator quit {process.returncode}")
        # adb can have a transport before Android can service a command.
        # Poll only this read-only boot probe within the existing deadline.
        try:
            probe = sp.run(
                [ADB, "-s", SERIAL, "shell", "getprop", "sys.boot_completed"],
                stdin=sp.DEVNULL, capture_output=True, check=False,
                timeout=min(12, max(.01, end-time.monotonic())),
            )
        except sp.TimeoutExpired:
            emit("android-boot-probe", timed_out=True)
            continue
        if probe.returncode == 0 and probe.stdout.strip() == b"1":
            check(shell("getprop", "ro.kernel.qemu"), "1", "only an emulator is eligible")
            check(shell("getprop", "ro.build.version.sdk"), "34", "API")
            return
        time.sleep(2)
    raise AssertionError("Android did not finish booting")


def config():
    ROOT.mkdir(mode=0o700, exist_ok=True)
    path = AVD / "UnreadLab.avd"
    path.mkdir(parents=True)
    (AVD / "UnreadLab.ini").write_text(f"avd.ini.encoding=UTF-8\npath={path}\ntarget=android-34\n")
    (path / "config.ini").write_text("""AvdId=UnreadLab
PlayStore.enabled=false
abi.type=x86_64
avd.ini.displayname=UnreadLab
avd.ini.encoding=UTF-8
disk.dataPartition.size=2048M
hw.cpu.arch=x86_64
hw.cpu.ncore=2
hw.device.name=pixel_6
hw.device.manufacturer=Google
hw.gps=no
hw.gpu.enabled=yes
hw.gpu.mode=swiftshader
hw.keyboard=yes
hw.lcd.density=320
hw.lcd.height=1600
hw.lcd.width=800
hw.ramSize=2048
hw.sdCard=no
image.sysdir.1=system-images/android-34/default/x86_64/
runtime.network.latency=none
runtime.network.speed=full
showDeviceFrame=no
tag.id=default
tag.display=Default
vm.heapSize=256
""")
    (ROOT / ".android/advancedFeatures.ini").write_text("Vulkan = off\n")
    (ROOT / ".android/emu-update-last-check.ini").touch()


def main(stage):
    require(os.getuid() and Path("/.dockerenv").is_file(), "unprivileged Docker only")
    check([name for _, name in socket.if_nameindex()], ["lo"], "network")
    require(os.statvfs("/").f_flag & os.ST_RDONLY, "read only")
    config()
    version = invoke(ADB, "version").decode().splitlines()
    print(version[0])
    invoke(ADB, "start-server")
    log = OUT / "emulator.log"
    args = [
        EMU,
        "-avd",
        "UnreadLab",
        "-port",
        "5554",
        "-accel",
        "on",
        "-no-window",
        "-no-audio",
        "-no-snapshot",
        "-no-boot-anim",
        "-no-metrics",
        "-camera-front",
        "none",
        "-camera-back",
        "none",
        "-gpu",
        "swiftshader",
    ]
    with log.open("wb") as output:
        process = sp.Popen(args, stdin=sp.DEVNULL, stdout=output, stderr=sp.STDOUT)
        started = time.monotonic()
        try:
            ready(process, log)
            emit(
                "android-boot",
                api=34,
                elapsed_s=round(time.monotonic() - started, 1),
                screen=shell("wm", "size"),
            )
            shell("input", "keyevent", "KEYCODE_WAKEUP")
            shell("wm", "dismiss-keyguard")
            shell("settings", "put", "system", "screen_off_timeout", "1800000")
            for animation in [
                "transition_animation_scale",
                "window_animation_scale",
                "animator_duration_scale",
            ]:
                shell("settings", "put", "global", animation, "0")
            require(APP not in shell("pm", "list", "packages", APP), "fresh disposable app required")
            require(b"Success" in adb("install", "-g", APK, timeout=150), "debug APK install")
            check(shell("pm", "list", "packages", APP), "package:" + APP, "installed app ID")
            if stage == "joined":
                from joined import exercise
            elif stage in ("roster", "card-owner", "archive", "page-first", "page-early"):
                from roster import exercise
            else:
                from verify import exercise
            exercise(stage, adb, shell, OUT)
        finally:
            with contextlib.suppress(Exception):
                if alive():
                    adb("emu", "kill", timeout=12)
            with contextlib.suppress(sp.TimeoutExpired):
                process.wait(timeout=15)
            if process.poll() is None:
                process.kill()
                # A busy KVM worker can take time to release its image.
                # Always reap this process without hiding a UI assertion.
                process.wait()
            with contextlib.suppress(AssertionError):
                invoke(ADB, "kill-server", must=False, timeout=12)


if __name__ == "__main__":
    main(sys.argv[1])
