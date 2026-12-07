#!/bin/sh
# Installs Dashledge Host Helper from a build of your own; releases ship a signed .pkg instead.
# Run from a folder holding the dashledge-helper binary and this folder's files:
#   sudo ./install.sh
# Nothing is downloaded.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
[ "$(id -u)" = 0 ] || { echo "Run this as root: sudo $0" >&2; exit 1; }
launchctl bootout system /Library/LaunchDaemons/com.dashledge.helper.plist 2>/dev/null || true
echo "Installing /usr/local/bin/dashledge-helper"
mkdir -p /usr/local/bin /usr/local/share/dashledge-helper
install -m 0755 "$here/dashledge-helper" /usr/local/bin/dashledge-helper
install -m 0755 "$here/uninstall.sh" /usr/local/share/dashledge-helper/uninstall.sh
install -m 0644 -o root -g wheel "$here/com.dashledge.helper.plist" /Library/LaunchDaemons/com.dashledge.helper.plist
"$here/setup.sh"
echo "macOS may ask whether dashledge-helper may accept incoming connections; allow it."
