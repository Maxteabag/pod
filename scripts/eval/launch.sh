#!/bin/bash
# Invoked only over SSH. No Docker context, caller-supplied image, fixture or URL.
set -euo pipefail
test "$(hostname)" = ws-pa-01
test "$(cat /etc/machine-id)" = f523cd4cf5e042f8a87edda7711932cb
docker=(env -i PATH=/usr/bin:/bin HOME=/nonexistent /usr/bin/docker --host=unix:///var/run/docker.sock)
test "$("${docker[@]}" info --format '{{.ID}} {{.Name}}')" = '97e7ff8f-6f39-4bf8-b17d-b13c0c13a1f7 ws-pa-01'
image=sha256:3ce660ccca4ccf3ae8314504fa02c4804ba8be9e5946c93e6ea735537df4beb7
test "$("${docker[@]}" image inspect --format '{{.Id}}' "$image")" = "$image"
[[ $1 =~ ^feat-(janitor-eval-lab|intentions-qa-sense)-[a-z0-9.-]+-[0-9a-f]{8}-janitor-eval-lab$ ]]
[[ $4 == all || $4 == intentions ]]
[[ $2 =~ ^(codex|opencode|offline|qwen)$ && $3 =~ ^[1-9][0-9]*$ ]]
src=/fast/src/$1/server-rs/target/debug
test "$(realpath "$src")" = "$src"
mountpoint -q /fast
lab=$(mktemp -d /fast/janitor-eval-lab-XXXXXXXX)
model_id=
cleanup() {
    if [[ $model_id =~ ^[0-9a-f]{64}$ ]]; then
        "${docker[@]}" stop "$model_id" >/dev/null
    fi
    rm -rf -- "$lab"
}
trap cleanup EXIT
for bin in clarp-host clarp-shim; do
    test -x "$src/$bin" && test ! -L "$src/$bin"
    strip -o "$lab/$bin" "$src/$bin"
done
# The first line contains only the runner sources. No credential is sent until
# the isolated process has verified its environment and requested sign-in.
read -r files
printf %s "$files" | base64 -d | tar -xzf - -C "$lab"
chmod 644 "$lab"/*.py "$lab"/inside.sh
chmod 755 "$lab" "$lab"/clarp-* "$lab"/transcript.py "$lab"/seats.py
(cd "$lab" && sha256sum clarp-host clarp-shim *.py > SHA256SUMS && chmod 644 SHA256SUMS)
network=(--network bridge --sysctl net.ipv6.conf.all.disable_ipv6=1)
if [[ $2 == qwen ]]; then
    # Only this public GGUF is shared. No connection to a running model service.
    weights=/fast/casual-eval-04bc12-judge/model.gguf
    test "$(realpath "$weights")" = "$weights"
    test "$(sha256sum "$weights" | cut -d' ' -f1)" = 3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597
    model_id=$("${docker[@]}" run --rm -d --name "$(basename "$lab")-model" --init \
        --no-healthcheck --network none --user 1000:1000 --cap-drop ALL --read-only --tmpfs /tmp \
        --security-opt no-new-privileges --log-driver none --entrypoint /app/llama-server \
        --mount "type=bind,src=$weights,dst=/model.gguf,readonly" \
        sha256:e51aa1f83e8771333b8c7e0e774b886933141a5063dae6d7f90b85aaae79b2ee \
        -m /model.gguf -c 16384 -np 1 -t 3 -tb 3 --poll 0 --poll-batch 0 --host 127.0.0.1 --port 18822 --no-warmup)
    test "$("${docker[@]}" inspect --format '{{.HostConfig.NetworkMode}}' "$model_id")" = none
    network=(--network "container:$model_id")
fi
"${docker[@]}" run --rm --name "$(basename "$lab")" --init -i --log-driver none \
    --read-only "${network[@]}" --ulimit nofile=65536:65536 --cap-add NET_ADMIN \
    --security-opt no-new-privileges \
    --tmpfs /tmp:exec,mode=1777 --tmpfs /var/tmp:exec,mode=1777 \
    --mount "type=bind,src=$lab,dst=/opt/lab,readonly" "$image" bash /opt/lab/inside.sh "$2" "$3" "$4"
