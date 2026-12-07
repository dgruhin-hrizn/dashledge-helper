#!/bin/sh
# Installs Dashledge Host Helper as a launchd daemon. Run from the release folder:
#   sudo ./install.sh
# It copies the binary to /usr/local/bin, adds the _dashledgehelper user and starts the daemon.
# Nothing is downloaded.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
[ "$(id -u)" = 0 ] || { echo "Run this as root: sudo $0" >&2; exit 1; }
user=_dashledgehelper
data="/Library/Application Support/Dashledge Helper"

if ! dscl . -read "/Users/$user" >/dev/null 2>&1; then
  echo "Adding the $user system user"
  id=400
  while dscl . -list /Users UniqueID | awk '{print $2}' | grep -qx "$id" || dscl . -list /Groups PrimaryGroupID | awk '{print $2}' | grep -qx "$id"; do id=$((id + 1)); done
  dscl . -create "/Groups/$user"
  dscl . -create "/Groups/$user" PrimaryGroupID "$id"
  dscl . -create "/Groups/$user" RealName "Dashledge Host Helper"
  dscl . -create "/Users/$user"
  dscl . -create "/Users/$user" UniqueID "$id"
  dscl . -create "/Users/$user" PrimaryGroupID "$id"
  dscl . -create "/Users/$user" UserShell /usr/bin/false
  dscl . -create "/Users/$user" NFSHomeDirectory /var/empty
  dscl . -create "/Users/$user" RealName "Dashledge Host Helper"
  dscl . -create "/Users/$user" IsHidden 1
fi

echo "Installing /usr/local/bin/dashledge-helper"
mkdir -p /usr/local/bin
install -m 0755 "$here/dashledge-helper" /usr/local/bin/dashledge-helper
mkdir -p "$data"
chown "$user:$user" "$data"
chmod 0700 "$data"

log="/Library/Logs/Dashledge Helper.log"
touch "$log"
chown "$user:$user" "$log"
chmod 0640 "$log"

echo "Starting the daemon"
plist=/Library/LaunchDaemons/com.dashledge.helper.plist
launchctl bootout system "$plist" 2>/dev/null || true
install -m 0644 -o root -g wheel "$here/com.dashledge.helper.plist" "$plist"
launchctl bootstrap system "$plist"

echo
echo "Running. Pair Dashledge with:"
echo "  sudo dashledge-helper pair --name \"<this Dashledge's name>\""
echo "macOS may ask whether dashledge-helper may accept incoming connections; allow it."
