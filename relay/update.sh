#!/usr/bin/env bash
# Started by a timer. Gets the newest VoidConnect relay from GitHub, and only uses it if the signature is right.
set -euo pipefail
here=/usr/local/lib/voidconnect-relay
relay=/usr/local/bin/voidconnect-relay
from=${VOIDCONNECT_UPDATES:-https://github.com/Defalt2102/VoidConnect/releases}
name=VoidConnect-Relay-Source.tar.gz
key=$(cat "$here/update.key")
now=$("$relay" build)
[ "$now" != 0 ] || { echo "Built by hand, so it doesn't update itself."; exit 0; }
work=$(mktemp -d "${TMPDIR:-/var/tmp}/voidconnect-update.XXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
get() { curl -fsSL --retry 3 --connect-timeout 15 --max-filesize "$3" "$from/$1" -o "$2"; }
get latest/download/update.json update.json 65536 || { echo "There is no release, or GitHub can't be reached."; exit 0; }
get latest/download/update.json.sig update.json.sig 1024
new=$("$relay" verify "$key" update.json update.json.sig)
[ "$new" -gt "$now" ] || { echo "Build $now is the newest."; exit 0; }
[ "$(cat "$here/skip" 2>/dev/null || true)" != "$new" ] || { echo "Build $new didn't run here."; exit 0; }
get "download/build-$new/$name" "$name" 104857600
"$relay" verify "$key" update.json update.json.sig "$name" "$name" >/dev/null
tar -xzf "$name" relay/setup.sh
echo "Updating from build $now to $new"
VOIDCONNECT_SOURCE=$work/$name VOIDCONNECT_BUILD=$new bash relay/setup.sh
