#!/usr/bin/env bash
# A headless behaviour check of the Slint app against the fake Host (no
# display, private bus, scratch config): slint-app/tests/check.sh NAME [OUT]
set -uo pipefail
cd "$(dirname "$0")/../.."
# pair runs the command line, not the window (and runs on macOS too).
[ "$1" = pair ] && exec slint-app/tests/pair-check.sh "${2:-slint-app/docs/checks/pair}"
# screens-LANG: the main screens in one language, for translation review.
case $1 in screens-*) exec slint-app/tests/screens.sh "${1#screens-}" "${2:-slint-app/docs/checks/$1}" ;; esac
# Use the same viewer driver and assertions in each shipped language.
case $1 in codeblocks-en|codeblocks-nb|codeblocks-zh-Hans|codeblocks-hi|codeblocks-es|codeblocks-fr)
    export CLARP_LANGUAGE="${1#codeblocks-}"
    set -- codeblocks "${2:-slint-app/docs/checks/$1}"
esac
name=$1; out=$(realpath -m "${2:-slint-app/docs/checks}"); mkdir -p "$out"
if [[ "$name" == artifact-canvas ]]; then export CLARP_TEST_CANVAS_LIBRARY=1; fi
case $name in
    themes)
        # run_stages gives each theme 15 seconds for both captures. Allow
        # another minute for launch and the three setup stages, keeping
        # the usual two-minute limit as a floor for individual theme shots.
        limit=$(/usr/bin/python3 - <<'PY'
import json, os
from pathlib import Path
selection = os.environ.get("CLARP_CHECK_THEMES")
if selection:
    count = len(selection.split(","))
else:
    catalogs = ("core/src/reading_themes.json", "core/src/personalities.json")
    count = sum(len(json.loads(Path(path).read_bytes())) for path in catalogs)
print(max(120, 60 + 15 * count))
PY
        ) || exit 1
        ;;
    # The full scroll walk spans hundreds of rows and multiple slow
    # pages. Each individual stage keeps its 15-second deadline.
    native-glass|artifact-canvas) limit=420 ;;
    web-timings|canvas-media|artifacts|artifact-open|scroll|scroll-jump|live|row-overlap|frame-budget|long-chat-cost) limit=300 ;;
    artifact-keys|scrollbar) limit=600 ;;
    focus-composer) limit=240 ;;
    *) limit=120 ;;
esac
# desktop reports presence, which needs an unlocked login session: its own,
# not the machine's (a CI runner has none).
[ "$name" = desktop ] && export CLARP_TEST_LOGIN=unlocked
[[ "$name" == instance || "$name" == protocol-links ]] && export CLARP_TEST_INSTANCE=1
# notify-daemon sends popups over D-Bus to its own slow daemon on the
# private bus, not into the notification log.
[[ "$name" == notify-daemon || "$name" == notify-restart ]] && export CLARP_TEST_NOTIFY_DAEMON=1
# The null sink "plays" a clip this long, so a check can pause it.
case $name in artifacts|artifact-keys) export CLARP_TEST_SILENT_CLIP_MS=4000 ;; esac
# roster-stale lets a slow snapshot time out in 1.5 s, not a minute.
[ "$name" = roster-stale ] && export CLARP_SNAPSHOT_TIMEOUT_MS=1500
# A peer that goes away shows as unreachable after the outage grace (15 s).
[[ "$name" = all-hosts || "$name" = host-down ]] && export CLARP_OUTAGE_GRACE_MS=1500
scratch=$(mktemp -d /var/tmp/clarp-slint-check.XXXXXX)
trap 'kill "$host" ${third_party:-} 2>/dev/null; wait "$host" ${third_party:-} 2>/dev/null; rm -rf "$scratch"' EXIT
host_args=()
[[ "$name" == unread || "$name" == unread-peers || "$name" == sidebar-calm ]] && host_args=(--chat-read-cursor)
[ "$name" = startup ] && host_args=(--roster 100)
# frame-budget: a real fleet on a laptop's panel (2400x1500 px).
# explorer: a fleet longer than the explorer shows.
[ "$name" = chat-energy ] && { host_args=(--roster 40); export CLARP_HEADLESS_SIZE=1280x800; }
[ "$name" = chat-switch ] && { host_args=(--roster 350); export CLARP_HEADLESS_SIZE=1280x800 TZ=UTC CLARP_LANGUAGE=en; }
[ "$name" = long-chat-cost ] && { host_args=(--roster 60); export CLARP_HEADLESS_SIZE=1600x1000; }
[ "$name" = explorer ] && host_args=(--roster 180)
[ "$name" = gallery-audit ] && host_args=(--proactive)
[ "$name" = fleet-brief ] && host_args=(--roster 1500 --branch-example)
# Include real last-message fields for the agent preview in the switcher.
[ "$name" = switcher ] && host_args=(--branch-example)
[[ "$name" = conversation-branches || "$name" = branch-loading || "$name" = branch-reply || "$name" = branch-siblings ]] && host_args=(--branch-example)
# Rachel's prompt is at 10:00 UTC. Exercise the full two-digit hour
# and English AM/PM marker regardless of the machine's local clock.
[ "$name" = workspace-chrome ] && export TZ=UTC CLARP_LANGUAGE=en
[ "$name" = gallery-pair-width ] && export TZ=UTC CLARP_LANGUAGE=en CLARP_CHECK_THEME=hacker CLARP_CHECK_SCALE=100
[[ "$name" == zen-reading || "$name" == tooltip-shortcuts || "$name" == message-actions ]] && export CLARP_HEADLESS_SIZE=1280x800 CLARP_LANGUAGE=en
# Cross an hour offscreen. The 90px header changes the fit of the key
# if sized by the current tick. The 58px header also gains an hour digit.
if [[ "$name" = work-rollover || "$name" = work-rollover-long ]]; then
    if [ "$name" = work-rollover-long ]; then
        export CLARP_TEST_WORK_ROLLOVER=10 CLARP_HEADLESS_SIZE=820x1520
        export CLARP_CHECK_CODE_FONT="${CLARP_CHECK_CODE_FONT:-IBM Plex Mono}"
    else
        export CLARP_TEST_WORK_ROLLOVER=1 CLARP_HEADLESS_SIZE=960x800
    fi
    name=conversation-view
    unset CLARP_EMPTY_STARTUP
    export TZ=UTC CLARP_LANGUAGE=en
    export CLARP_CHECK_THEME=obsidian-frost-dark CLARP_CHECK_SCALE=125
    export CLARP_WORKSPACE_STORE="$scratch/workspaces.json"
    /usr/bin/python3 - >"$CLARP_WORKSPACE_STORE" <<'PYTHON' || exit 1
import json, os
ratio = 0.15 if os.environ["CLARP_TEST_WORK_ROLLOVER"] == "10" else 0.186
split = {"id": "split-1", "kind": "split", "direction": "vertical", "ratio": ratio,
         "first": {"id": "pane-1", "kind": "leaf", "session": "rachel"},
         "second": {"id": "pane-2", "kind": "leaf", "session": "mike"}}
layout = {"version": 1, "active": "workspace-1", "names": {"workspace-1": "Work"},
          "states": {"workspace-1": {"activePaneId": "pane-1", "root": split}}}
print(json.dumps({"collectionV1": json.dumps(layout)}))
PYTHON
fi
# The scroll-send fixture brings a whole old reply just inside the viewport.
[ "$name" = scroll-send ] && export CLARP_HEADLESS_SIZE="${CLARP_HEADLESS_SIZE:-1280x820}"
# Exercise fractional device-pixel rounding and the picker's viewport cap.
[ "$name" = chrome ] && export CLARP_HEADLESS_SIZE="${CLARP_HEADLESS_SIZE:-1280x600@1.25}"
[ "$name" = pod-ui-v2-visual ] && export CLARP_TEST_POD_UI_V2=1 CLARP_LANGUAGE=en
[ "$name" = frame-budget ] && { host_args=(--roster 180); export CLARP_HEADLESS_SIZE=1600x1000@1.5; }
cp slint-app/docs/screens/markdown-paper.png "$scratch/photo.png"
# Exercise ordinary preset discovery in this check's disposable config.
if [[ "$name" == visual-matrix && -n "${CLARP_TEST_THEME_FILE:-}" ]]; then
    theme_dir="$scratch/c/MaxTeaBag/ClarpSlint/themes"
    mkdir -p "$theme_dir" && cp -- "$CLARP_TEST_THEME_FILE" "$theme_dir/fixture.json" || exit 1
fi
# Only the private state tree below is eligible for the live swap check.
if [[ "$name" == omarchy ]]; then
    export CLARP_TEST_OMARCHY="$scratch/s/omarchy/current" CLARP_LANGUAGE=en CLARP_HEADLESS_SIZE=1280x840
    for slug in tokyo-night catppuccin-latte gruvbox; do
        mkdir -p "$CLARP_TEST_OMARCHY/$slug" || exit 1
        cp "core/tests/fixtures/omarchy/$slug.toml" "$CLARP_TEST_OMARCHY/$slug/colors.toml" || exit 1
    done
    mv "$CLARP_TEST_OMARCHY/tokyo-night" "$CLARP_TEST_OMARCHY/theme" || exit 1
    echo tokyo-night > "$CLARP_TEST_OMARCHY/theme.name"
fi
# The "microphone": a second of tone, never the user's device.
/usr/bin/python3 -c "import math,struct,wave,sys; w=wave.open(sys.argv[1],'wb'); w.setnchannels(1); w.setsampwidth(2); w.setframerate(16000); w.writeframes(b''.join(struct.pack('<h',int(8000*math.sin(i/8))) for i in range(16000))); w.close()" "$scratch/voice.wav"
mkdir -p "$scratch/home" && mkdir -m 700 "$scratch/run"
# The video is long enough for a five-second seek without hitting EOF.
# A separate audio clip gives us time to observe playback and pause it.
if [ "$name" = card-playback ]; then export CLARP_TEST_CARD_PLAYBACK=1 CLARP_TEST_SILENT_CLIP_MS=10000 CLARP_HEADLESS_SIZE=1280x1100; fi
if [ "$name" = playback-fallback ]; then export CLARP_NO_LIBMPV=1 CLARP_TEST_SILENT_CLIP_MS=10000; fi
if [ "$name" = audio-timings ]; then
    host=""
    export CLARP_LANGUAGE=en CLARP_HEADLESS_SIZE=1280x800 CLARP_BUDGET_CLOCK=display
    export CLARP_TEST_AUDIO="$scratch/audio.mp3"
    # Leave quiet regions at both seek targets so the thumb is isolated.
    ffmpeg -loglevel error -y -f lavfi -i sine=frequency=660:sample_rate=48000 -t 6 \
        -af "volume='between(t,2,4)':eval=frame" "$CLARP_TEST_AUDIO" || exit 1
    cp "$CLARP_TEST_AUDIO" "$out/audio-fixture.mp3" || exit 1
fi
if [ "$name" = hd-timings ]; then
    host=""
    # Stage one independently verified clip, identical across paired builds.
    # Run tests/hd_fixture.py on the worker. It also checks existing files.
    [[ ${CLARP_HD_CLIP:-} = /* && ${CLARP_CHECK_PROFILE:-} = release ]] || {
        echo "FAIL hd-timings needs CLARP_HD_CLIP=/absolute/clip.mp4 and CLARP_CHECK_PROFILE=release" >&2
        exit 1
    }
    export CLARP_LANGUAGE=en CLARP_HEADLESS_SIZE=1280x800 CLARP_BUDGET_CLOCK=display
    export CLARP_TEST_VIDEO="$scratch/clip.mp4"
    unset CLARP_TEST_VIDEO_SOUND_FILE
    cp -- "$CLARP_HD_CLIP" "$CLARP_TEST_VIDEO" || exit 1
    cp -- "$CLARP_HD_CLIP.json" "$CLARP_TEST_VIDEO.json" || exit 1
fi
if [ "$name" = scrub-timings ]; then
    host="" # The cleanup trap is already active if fixture generation fails.
    # Burn a nine-bit picture number into testsrc2. Each bit has a white
    # edge in exactly one of two rows, readable even after letterboxing.
    export CLARP_LANGUAGE=en CLARP_HEADLESS_SIZE=1280x800 CLARP_BUDGET_CLOCK=display
    export CLARP_TEST_VIDEO="$scratch/clip.mp4"
    stamp="drawbox=x=0:y=96:w=320:h=48:c=black:t=fill"
    for bit in {0..8}; do
        x=$((48 + 28 * bit))
        mask=$((1 << bit))
        stamp+=",drawbox=x=$x:y=96:w=14:h=24:c=white:t=fill:enable='bitand(n,$mask)'"
        stamp+=",drawbox=x=$x:y=120:w=14:h=24:c=white:t=fill:enable='eq(bitand(n,$mask),0)'"
    done
    ffmpeg -loglevel error -y -f lavfi -i testsrc2=size=320x240:rate=25 -f lavfi -i sine=frequency=440:sample_rate=48000 \
        -t 12 -vf "$stamp" -c:v libx264 -threads:v 1 -pix_fmt yuv420p -g 50 -sc_threshold 0 -b:v 210k -maxrate 240k -bufsize 240k \
        -c:a aac -b:a 48k -movflags +faststart "$CLARP_TEST_VIDEO" || exit 1
    # Decode the muxed file independently. Certify the pixel-to-PTS map
    # and actual keyframes before the app starts or any samples are timed.
    /usr/bin/python3 - "$CLARP_TEST_VIDEO" <<'PY' || exit 1
import hashlib, json, pathlib, subprocess, sys
clip = pathlib.Path(sys.argv[1])
frames = json.loads(subprocess.check_output([
    "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_frames", "-show_entries",
    "frame=best_effort_timestamp_time,key_frame", "-of", "json", clip]))["frames"]
pixels = subprocess.check_output([
    "ffmpeg", "-v", "error", "-i", clip, "-vf", "crop=320:48:0:96",
    "-pix_fmt", "gray", "-f", "rawvideo", "-"])
size = clip.stat().st_size
if size > 512 * 1024 or len(frames) != 300 or len(pixels) != 300 * 320 * 48:
    sys.exit("FAIL scrub fixture must be a single slab with 300 decoded frames")
for n, frame in enumerate(frames):
    if float(frame["best_effort_timestamp_time"]) != n / 25 or frame["key_frame"] != int(n % 50 == 0):
        sys.exit(f"FAIL scrub fixture PTS or keyframe at frame {n}")
    for bit in range(9):
        x = 48 + bit * 28
        for row, high in [(12, bool(n & (1 << bit))), (36, not (n & (1 << bit)))]:
            at = (n * 48 + row) * 320 + x
            if pixels[at - 6] > 64 or abs(pixels[at + 6] - 255 * high) > 64:
                sys.exit(f"FAIL scrub fixture barcode at frame {n} bit {bit} row {row}")
print("perf scrub_fixture", json.dumps({"frames": len(frames), "fps": 25, "gop": 50,
      "bytes": size, "sha256": hashlib.sha256(clip.read_bytes()).hexdigest()}))
PY
    cp "$CLARP_TEST_VIDEO" "$out/scrub-fixture.mp4" || exit 1
fi
if [[ "$name" == playback || "$name" == playback-audio || "$name" == playback-fallback || "$name" == playback-timings || "$name" == playback-floating || "$name" == card-playback ]]; then
    ffmpeg -loglevel error -y -f lavfi -i sine=frequency=660:sample_rate=48000 -t 6 "$scratch/audio.mp3" || exit 1
    export CLARP_TEST_AUDIO="$scratch/audio.mp3"
    if [[ "$name" == playback || "$name" == playback-timings || "$name" == playback-floating || "$name" == card-playback ]]; then
        ffmpeg -loglevel error -y -f lavfi -i testsrc2=size=320x240:rate=25 -f lavfi -i sine=frequency=440:sample_rate=48000 \
            -t 12 -c:v libx264 -profile:v high -pix_fmt yuv420p -c:a aac -b:a 96k -movflags +faststart "$scratch/clip.mp4" || exit 1
        export CLARP_TEST_VIDEO="$scratch/clip.mp4"
        if [ "$name" = playback ]; then export CLARP_TEST_VIDEO_SOUND_FILE="$out/playback-sound.wav"; fi
    fi
fi
if [ "$name" = canvas-media ]; then
    ffmpeg -loglevel error -y -f lavfi -i testsrc2=size=480x270:rate=24 \
        -f lavfi -i sine=frequency=440:sample_rate=48000 -t 12 \
        -c:v libx264 -pix_fmt yuv420p -c:a aac -movflags +faststart "$scratch/canvas.mp4" || exit 1
    ffmpeg -loglevel error -y -f lavfi -i sine=frequency=660:sample_rate=48000 \
        -t 12 "$scratch/canvas.mp3" || exit 1
    export CLARP_TEST_VIDEO="$scratch/canvas.mp4" CLARP_TEST_AUDIO="$scratch/canvas.mp3"
fi
if [ "$name" = web-video ]; then
    ffmpeg -loglevel error -y -f lavfi -i testsrc2=size=320x240:rate=25 -f lavfi -i sine=frequency=440:sample_rate=48000 \
        -t 12 -c:v libvpx -c:a libvorbis "$scratch/clip.webm" || exit 1
    export CLARP_TEST_VIDEO="$scratch/clip.webm" CLARP_NO_LIBMPV=1 CLARP_TEST_WEB_VIDEO=1
fi
# The terminal launcher an agent terminal needs (and a CLI); never run,
# since CLARP_TEST_TERMINAL_LOG records the launch instead.
mkdir -p "$scratch/bin"
for program in claude xdg-terminal-exec; do printf '#!/bin/sh\nexit 1\n' > "$scratch/bin/$program"; chmod +x "$scratch/bin/$program"; done
# artifact-open opens pages for real, in a fake default browser that
# fetches the page as a browser would, then logs its pid and arguments.
open_log="$scratch/urls"
if [ "$name" = artifact-open ]; then
    open_log=""
    export CLARP_TEST_BROWSER_LOG="$scratch/browser.log"
    printf '#!/bin/sh\necho fake-browser.desktop\n' > "$scratch/bin/xdg-settings"
    # The "third-party" web: every *.example.com name, over HTTPS with a
    # throwaway certificate; it logs each request's headers.
    export CLARP_TEST_THIRD_PARTY_LOG="$scratch/third-party.log"
    openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=example.com -addext "subjectAltName=DNS:*.example.com" \
        -keyout "$scratch/tp-key.pem" -out "$scratch/tp-cert.pem" 2>/dev/null
    cat > "$scratch/third_party.py" <<'PY'
import http.server, json, ssl, sys
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_GET(self):
        with open(sys.argv[1], "a") as log:
            log.write(json.dumps({"path": self.path, "headers": dict(self.headers.items())}) + "\n")
        body = b"window.chart = 1" if self.path.startswith("/chart.js") else b"42"
        self.send_response(200)
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(sys.argv[2], sys.argv[3])
server.socket = context.wrap_socket(server.socket, server_side=True)
open(sys.argv[4], "w").write(str(server.server_address[1]))
server.serve_forever()
PY
    /usr/bin/python3 "$scratch/third_party.py" "$CLARP_TEST_THIRD_PARTY_LOG" "$scratch/tp-cert.pem" "$scratch/tp-key.pem" "$scratch/tp-port" &
    third_party=$!
    for _ in $(seq 50); do [ -s "$scratch/tp-port" ] && break; sleep 0.1; done
    export CLARP_TEST_THIRD_PARTY_PORT=$(cat "$scratch/tp-port")
    export CLARP_TEST_CHROME=$(command -v google-chrome-stable || command -v google-chrome || command -v chromium || true)
    cat > "$scratch/bin/google-chrome-stable" <<'SH'
#!/bin/sh
for url; do :; done
page="$CLARP_TEST_BROWSER_LOG.page$$"
# Keep the original HTTP framing. Printing a parsed header collection
# converts CRLF to LF and can hide a malformed response.
/usr/bin/python3 - "$url" "$page" <<'PY' || exit 1
import shutil, socket, sys, urllib.parse
u = urllib.parse.urlsplit(sys.argv[1])
if u.scheme != "http" or u.hostname != "127.0.0.1" or u.port is None:
    raise SystemExit("Expected the private report server")
path = urllib.parse.urlunsplit(("", "", u.path, u.query, ""))
with socket.create_connection((u.hostname, u.port), timeout=5) as sock:
    sock.sendall(f"GET {path} HTTP/1.1\r\nHost: {u.netloc}\r\nConnection: close\r\n\r\n".encode("ascii"))
    with sock.makefile("rb") as response, open(sys.argv[2], "wb") as out:
        shutil.copyfileobj(response, out)
PY
# A page that reaches the third-party web is also rendered by a real,
# headless Chrome (its own profile), *.example.com pointing at the fake web.
if grep -q 'chart.js?from=' "$page" && [ -n "$CLARP_TEST_CHROME" ]; then
    timeout 30 "$CLARP_TEST_CHROME" --headless=new --no-sandbox --disable-gpu --no-first-run \
        --user-data-dir="$page.profile" --ignore-certificate-errors \
        --host-resolver-rules="MAP *.example.com 127.0.0.1:$CLARP_TEST_THIRD_PARTY_PORT" \
        --virtual-time-budget=4000 --dump-dom "$url" > "$page.dom" 2> "$page.chrome-log"
fi
echo "$$ $*" >> "$CLARP_TEST_BROWSER_LOG"
SH
    # Links go to the opener: a fake one logs what it was handed.
    export CLARP_TEST_OPENER_LOG="$scratch/opener.log"
    printf '#!/bin/sh\necho "$*" >> "$CLARP_TEST_OPENER_LOG"\n' > "$scratch/bin/xdg-open"
    chmod +x "$scratch/bin/xdg-settings" "$scratch/bin/google-chrome-stable" "$scratch/bin/xdg-open"
    mkdir -p "$scratch/d/applications"
    printf '[Desktop Entry]\nName=Fake browser\nExec=%s --ozone-platform=wayland %%U\n' "$scratch/bin/google-chrome-stable" > "$scratch/d/applications/fake-browser.desktop"
fi
[ "$name" = host-software-update ] && export CLARP_TEST_HOST_UPDATE=1
if [ "$name" = modules-ui ]; then
    export CLARP_TEST_MODULE_CATALOGUE="${CLARP_TEST_MODULE_CATALOGUE:-257}"
fi
fixture=tests/fake_host.py
[ "$name" = recordings ] && fixture=tests/recordings_host.py
# What an idle window costs includes describing itself for remote control and
# the stall watchdog, both on in an installed window.
[ "$name" = chat-energy ] && { fixture=tests/control_host.py; export CLARP_STALL_THRESHOLD_MS="${CLARP_STALL_THRESHOLD_MS:-150}"; }
[ "$name" = gallery-intentions ] && fixture=tests/intentions_host.py
if [ "$name" = gallery-exports ]; then
    fixture=tests/export_host.py
    mkdir "$scratch/home/Downloads" || exit 1
fi
if [ "$name" = gallery-dashboard ]; then
    fixture=tests/dashboard_host.py
    export CLARP_CHECK_THEME=${CLARP_CHECK_THEME:-cyber-terminal}
    export CLARP_CHECK_SCALE=${CLARP_CHECK_SCALE:-180}
    export CLARP_HEADLESS_SIZE=${CLARP_HEADLESS_SIZE:-850x800@1.25}
fi
if [ "$name" = gallery-values-fit ]; then
    # The two engine names share a long prefix. The narrower case only
    # exercises wrapping at the larger type size.
    export CLARP_CHECK_THEME=hacker CLARP_CHECK_SCALE=180 CLARP_HEADLESS_SIZE=480x480 CLARP_LANGUAGE=en
    fixture=tests/switcher_host.py
fi
[[ "$name" == gallery-values || "$name" == gallery-sheets || "$name" == gallery-inspector ]] && fixture=tests/switcher_host.py
if [ "$name" = decision-snooze ]; then
    fixture=tests/decision_host.py
    export CLARP_LANGUAGE=en CLARP_HEADLESS_SIZE=1440x840 CLARP_CHECK_THEME=studio-dark
fi
if [ "$name" = browser-handoff ]; then
    fixture=tests/handoff_host.py
    export CLARP_LANGUAGE=en CLARP_HEADLESS_SIZE=1280x860 CLARP_CHECK_THEME=studio-dark
fi
[ "$name" = agent-dialogs ] && fixture=tests/queue_host.py
case "$name" in
    uploads) fixture=tests/uploads_host.py ;;
    upload-image) export CLARP_TEST_UPLOAD_IMAGE=1 ;;
    upload-image-handshake) export CLARP_TEST_UPLOAD_IMAGE=handshake; host_args=(--chat-read-cursor); fixture=tests/upload_host.py ;;
    upload-image-legacy) export CLARP_TEST_UPLOAD_IMAGE=legacy; name=upload-image ;;
    upload-image-unadvertised) export CLARP_TEST_UPLOAD_IMAGE=unadvertised; name=upload-image ;;
esac
[ "$name" = upload-image ] && fixture=tests/upload_host.py
if [ "$name" = tiers ]; then
    fixture=tests/tier_host.py
    name=composer-buttons
    export CLARP_TEST_TIERS=1
elif [[ "$name" == gallery-options || ("$name" == visual-matrix && -n "${CLARP_VISUAL_DENSE+x}") ]]; then
    fixture=tests/model_host.py
fi
/usr/bin/python3 "$fixture" --port-file "$scratch/port" --log "$scratch/host.log" "${host_args[@]}" &
host=$!
for _ in $(seq 300); do
    [ -s "$scratch/port" ] && break
    kill -0 "$host" 2>/dev/null || break
    sleep 0.1
done
if [ ! -s "$scratch/port" ]; then
    echo "FAIL fake Host did not publish its listening port" >&2
    exit 1
fi
# all-hosts: a second paired Host, read beside the first.
[ "$name" = inline-photos ] && export CLARP_TEST_INLINE_PHOTOS=1
if [[ "$name" == connection || "$name" == all-hosts || "$name" == card-playback || "$name" == native-ui-peers || "$name" == inline-photos || "$name" == unread-peers || "$name" == upload-image-handshake ]]; then
    peer_fixture=tests/fake_host.py
    [ "$name" = upload-image-handshake ] && peer_fixture=tests/upload_host.py
    /usr/bin/python3 "$peer_fixture" --port-file "$scratch/peer-port" --log "$scratch/peer.log" --peer "${host_args[@]}" &
    third_party=$!
    for _ in $(seq 50); do [ -s "$scratch/peer-port" ] && break; sleep 0.1; done
    export CLARP_TEST_PEER_URL="http://127.0.0.1:$(cat "$scratch/peer-port")" CLARP_TEST_PEER_LOG="$scratch/peer.log" CLARP_PEER_TOKEN=cld_probe_paired_device
fi
# A check runs the app once; startup runs it twice, with an empty portrait
# cache and then with the one the first run filled (a usual launch).
# CLARP_CHECK_PROFILE=release runs the release build.
# CLARP_CHECK_WRAP runs the app under a command (perf record ... --).
wrap=(); [ -n "${CLARP_CHECK_WRAP:-}" ] && read -ra wrap <<< "$CLARP_CHECK_WRAP"
[ "$name" = chat-energy ] && wrap=(env -u CLARP_TEST_FOREGROUND "${wrap[@]}")
# A real native child needs a parent on a display. The outer env below
# removes both inherited displays before xvfb-run creates the private one.
if [[ "$name" == native-glass || "$name" == artifact-canvas || ( "$name" == gallery-intentions && "${CLARP_NATIVE_RAIL:-}" == 1 ) ]]; then
    export CLARP_TEST_PRIVATE_X11=1 WINIT_UNIX_BACKEND=x11 SLINT_BACKEND=winit-skia XDG_SESSION_TYPE=x11
    wrap=(xvfb-run -a --server-args="-screen 0 1440x900x24 -nolisten tcp" "${wrap[@]}")
fi
# display-off: a real window drawn by the software Vulkan driver, under a
# layer that withholds its frames while a file exists.
if [ "$name" = display-off ]; then
    cc -shared -fPIC -O1 -Wall -Werror -o "$scratch/libwithhold.so" slint-app/tests/withhold_frames.c || exit 1
    cat > "$scratch/withhold.json" <<JSON
{"file_format_version": "1.0.0", "layer": {"name": "VK_LAYER_CLARP_withhold", "type": "GLOBAL",
 "library_path": "$scratch/libwithhold.so", "api_version": "1.3.0", "implementation_version": "1",
 "description": "Withholds swapchain images", "functions": {
 "vkGetInstanceProcAddr": "withhold_instance_proc", "vkGetDeviceProcAddr": "withhold_device_proc"}}}
JSON
    export VK_ADD_LAYER_PATH="$scratch" VK_INSTANCE_LAYERS=VK_LAYER_CLARP_withhold CLARP_TEST_WITHHOLD="$scratch/withhold"
    export CLARP_TEST_PRIVATE_X11=1 WINIT_UNIX_BACKEND=x11 SLINT_BACKEND=winit-skia-wgpu XDG_SESSION_TYPE=x11
    wrap=(xvfb-run -a --server-args="-screen 0 1440x900x24 -nolisten tcp" "${wrap[@]}")
fi
if [[ "$name" == inline-html-live ]]; then
    export CLARP_TEST_PRIVATE_X11=1 GDK_BACKEND=x11 WINIT_UNIX_BACKEND=x11
    export SLINT_BACKEND=winit-software XDG_SESSION_TYPE=x11
    wrap=(xvfb-run -a --server-args="-screen 0 1440x900x24 -nolisten tcp" "${wrap[@]}")
fi
if [[ "$name" == web-timings || "$name" == web-video || "$name" == canvas-media ]]; then
    export CLARP_TEST_PRIVATE_X11=1 GDK_BACKEND=x11 WINIT_UNIX_BACKEND=x11
    export SLINT_BACKEND=winit-software XDG_SESSION_TYPE=x11
    wrap=(xvfb-run -a --server-args="-screen 0 1280x800x24 -nolisten tcp" "${wrap[@]}")
fi
passes=(once); [ "$name" = startup ] && passes=(cold warm)
# Restart with the same scratch settings to verify the saved bindings,
# font or Studio theme. Most checks keep settings in memory.
settings=off; case $name in keymap|fonts|theme-studio|keyboard-hints) passes=(once restart); settings="$scratch/settings.json" ;; esac
if [ "${CLARP_TEST_WORK_ROLLOVER:-}" = 10 ]; then
    settings="$scratch/settings.json"
    /usr/bin/python3 - >"$settings" <<'PYTHON' || exit 1
import json, os
print(json.dumps({"conversation/timestampsVisible": True, "conversation/clock": "12h",
                  "typography/codeFamily": os.environ["CLARP_CHECK_CODE_FONT"],
                  "layout/scrollbar": "always", "layout/scrollbarWidth": 16}))
PYTHON
fi
# New installations start muted. Only these scratch profiles opt into
# playback. The banner check exercises speech failures before and after
# the first clip and the voice check also records a synthetic note.
if [ "$name" = voice ] || [ "$name" = banner ]; then
    settings="$scratch/settings.json"
    printf '%s\n' '{"audio/muted":false}' > "$settings"
fi
# A saved provider that can no longer start a session exercises the
# immediate refusal path without sending a Quick Summon draft.
if [ "$name" = gallery-overlays ]; then
    settings="$scratch/settings.json"
    printf '%s\n' '{"launch/backend":"agy"}' > "$settings"
fi
# The update check exercises the optional Activity bar.
if [ "$name" = host-software-update ]; then
    settings="$scratch/settings.json"
    printf '%s\n' '{"appearance/navRail":true}' > "$settings"
fi
# customize edits its settings file by hand, as a person would, in the theme
# whose sizes and colours it names.
if [ "$name" = customize ]; then
    settings="$scratch/settings.json"
    printf '%s\n' '{"appearance/readingTheme":"studio-dark"}' > "$settings"
fi
# chat-zoom zooms, then starts again (restart) to find the zoom kept.
[ "$name" = chat-zoom ] && { passes=(once restart); settings="$scratch/settings.json"; }
# form-events runs it twice too: what the first run queued is delivered by
# the second (the scratch data folder and the fake Host outlive the app).
[ "$name" = form-events ] && passes=(first second)
[ "$name" = recordings ] && { passes=(first second); settings="$scratch/settings.json"; export CLARP_TEST_SILENT_CLIP_MS=4000; }
expected=E2E_PASS
if [ "$name" = notify-restart ]; then
    # The wrapper keeps one private bus alive across two app processes.
    expected=$'E2E_PASS\nE2E_PASS'
    export CLARP_RESTART_LOG="$scratch/daemon.jsonl" CLARP_TRANSCRIPT_CACHE="$scratch/d/notification-cache"
    wrap=(/usr/bin/python3 "$PWD/slint-app/tests/restart-notifications.py" "${wrap[@]}")
fi
failed=0
logs=()
for pass in "${passes[@]}"; do
    [ "$pass" = once ] || echo "perf pass: $pass"
    log="$scratch/$pass.log"
    logs+=("$log")
    CLARP_EXPLORER_FAILURE_OUT="$out" CLARP_CHECK_PASS=$pass env -u WAYLAND_DISPLAY -u DISPLAY -u XDG_SESSION_ID CLARP_BASE_URL="http://127.0.0.1:$(cat "$scratch/port")" CLARP_TOKEN=probe-token CLARP_SETTINGS="$settings" \
        HOME="$scratch/home" XDG_RUNTIME_DIR="$scratch/run" \
        XDG_CONFIG_HOME="$scratch/c" XDG_CACHE_HOME="$scratch/k" XDG_DATA_HOME="$scratch/d" XDG_STATE_HOME="$scratch/s" \
        CLARP_AUDIO_OUTPUT=null CLARP_AUDIO_INPUT="file:$scratch/voice.wav" CLARP_KEYRING=off \
        CLARP_TEST_OPEN_URL="$open_log" CLARP_TEST_HOST_LOG="$scratch/host.log" \
        CLARP_TEST_ATTACH_FILE="$scratch/photo.png" CLARP_TEST_NOTIFY_LOG="$scratch/notifications" \
        CLARP_TEST_FOREGROUND=1 CLARP_TEST_CLIPBOARD="$scratch/clipboard" \
        CLARP_TEST_TERMINAL_LOG="$scratch/terminal.jsonl" PATH="$scratch/bin:$PATH" \
        timeout "$limit" dbus-run-session --config-file="$PWD/tests/private-bus.conf" -- \
        "${wrap[@]}" "target/${CLARP_CHECK_PROFILE:-debug}/clarp-slint" --check "$name" --out "$out" 2>&1 | tee "$log" | grep -E "^(ok|FAIL|E2E|perf)|panicked"
    pipeline=("${PIPESTATUS[@]}")
    # A restart must pass on its own. A crash after printing E2E_PASS
    # still fails the check, as does a missing, extra or failed verdict.
    if ! verdict=$(grep -E '^E2E_(PASS|FAIL)' "$log") || [[ $verdict != "$expected" ]] ||
        (( pipeline[0] || pipeline[1] || pipeline[2] )); then
        printf 'FAIL %s (%s) process=%s tee=%s filter=%s verdict=%q\n' "$name" "$pass" "${pipeline[@]}" "$verdict" >&2
        failed=1
    fi
done
# The app's whole log beside the shots, to read when a stage times out.
cat "${logs[@]}" > "$out/app.log" || exit 1
# What the fake Host was asked, and when.
cp "$scratch/host.log" "$out/host.log" 2>/dev/null
# artifact-open: what the third-party web saw, and what Chrome rendered.
[ -f "$scratch/third-party.log" ] && cp "$scratch/third-party.log" "$scratch"/browser.log.page*.dom "$out/" 2>/dev/null
if [ "$name" = notify-restart ]; then
    cp "$CLARP_RESTART_LOG" "$out/daemon.jsonl"
fi
exit "$failed"
