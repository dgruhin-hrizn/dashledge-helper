#!/bin/sh
# Removes Dashledge Host Helper. Its tokens and CA go too, so every paired Dashledge loses access.
#   sudo /usr/local/share/dashledge-helper/uninstall.sh
set -eu
[ "$(id -u)" = 0 ] || { echo "Run this as root: sudo $0" >&2; exit 1; }
plist=/Library/LaunchDaemons/com.dashledge.helper.plist
launchctl bootout system "$plist" 2>/dev/null || true
rm -f "$plist" /usr/local/bin/dashledge-helper
rm -rf /usr/local/share/dashledge-helper
rm -rf "/Library/Application Support/Dashledge Helper" "/Library/Logs/Dashledge Helper.log"
dscl . -delete /Users/_dashledgehelper 2>/dev/null || true
dscl . -delete /Groups/_dashledgehelper 2>/dev/null || true
pkgutil --forget com.dashledge.helper >/dev/null 2>&1 || true
echo "Dashledge Host Helper is removed."
