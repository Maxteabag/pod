# Spawned with positional arguments from the Desktop process.
set -eu
pid=$1 target=$2 source=$3 staging=$4
backup="${target}.rollback-tmp"
scratch=
cleanup() {
    if [ -n "$scratch" ]; then /bin/rm -rf -- "$scratch"; fi
    /bin/rm -rf -- "$staging"
}
trap cleanup EXIT

remaining=15
while kill -0 "$pid" 2>/dev/null; do
    if [ "$remaining" -eq 0 ]; then
        echo "Desktop did not exit before the update deadline" >&2
        exit 1
    fi
    /bin/sleep 1
    remaining=$((remaining - 1))
done

# Prepare beside the installed app to keep both moves on the same volume.
install_app() {
    scratch=$(/usr/bin/mktemp -d "${target%/*}/.pod-update.XXXXXXXX") || return 1
    /usr/bin/ditto "$source" "$scratch/candidate.app" || return 1
    /usr/bin/codesign --verify --deep --strict "$scratch/candidate.app" || return 1
    if [ -e "$backup" ] || [ -L "$backup" ]; then
        echo "Desktop rollback path already exists: $backup" >&2
        return 1
    fi
    /bin/mv -h -- "$target" "$backup" || return 1
    if /bin/mv -h -- "$scratch/candidate.app" "$target"; then
        /usr/bin/xattr -dr com.apple.quarantine "$target" || :
        if /usr/bin/open "$target"; then
            /bin/rm -rf -- "$backup" || :
            return 0
        fi
        /bin/mv -h -- "$target" "$scratch/failed.app" || return 1
    fi
    /bin/mv -h -- "$backup" "$target" || return 1
    return 1
}

if ! install_app; then
    echo "Desktop update could not be installed" >&2
    if [ -d "$target" ] && [ ! -e "$backup" ]; then /usr/bin/open "$target" || :; fi
    exit 1
fi
