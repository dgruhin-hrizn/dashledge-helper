#!/bin/sh
# Records one reply from each endpoint into docs/recorded/<name>/, for plugin tests.
#   HELPER_URL=https://192.168.1.20:7820 HELPER_CA=ca.pem scripts/record.sh linux-fedora
# The token is read from standard input, never from an argument, and never written anywhere.
# The host name and external volume names are replaced with placeholders.
set -eu
name=$1
: "${HELPER_URL:?set HELPER_URL}" "${HELPER_CA:?set HELPER_CA}"
printf 'Token: ' >&2; read -r token
out="$(dirname "$0")/../docs/recorded/$name"
mkdir -p "$out"
for endpoint in health system live disks sensors gpu; do
  printf 'header = "Authorization: Bearer %s"\n' "$token" |
    curl -sf --cacert "$HELPER_CA" -K - "$HELPER_URL/v1/$endpoint" |
    jq '(.. | objects | select(has("hostName")) | .hostName) |= "example-host"
        | (.. | objects | select(has("mount")) | .mount) |= sub("^/Volumes/.+$"; "/Volumes/External")
        | (.. | objects | select(has("mount")) | .mount) |= sub("^/(media|run/media|mnt)/.+$"; "/mnt/external")' \
    > "$out/$endpoint.json"
done
if grep -rq "$token" "$out"; then echo "The token ended up in a recording; deleting it." >&2; rm -rf "$out"; exit 1; fi
echo "Recorded $out" >&2
