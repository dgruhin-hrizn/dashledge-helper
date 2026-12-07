#!/bin/sh
# Sets up and starts the launchd daemon once the binary is in /usr/local/bin and the plist in
# /Library/LaunchDaemons: adds the _dashledgehelper user, its state folder and log, then
# (re)starts the daemon. The .pkg runs it as its postinstall script; install.sh runs it after
# copying the files. Safe to run again: an upgrade keeps the user, the state and every pairing.
set -eu
[ "$(id -u)" = 0 ] || { echo "Run this as root" >&2; exit 1; }
user=_dashledgehelper
data="/Library/Application Support/Dashledge Helper"
plist=/Library/LaunchDaemons/com.dashledge.helper.plist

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

mkdir -p "$data"
chown "$user:$user" "$data"
chmod 0700 "$data"

log="/Library/Logs/Dashledge Helper.log"
touch "$log"
chown "$user:$user" "$log"
chmod 0640 "$log"

chown root:wheel "$plist"
chmod 0644 "$plist"
launchctl bootout system "$plist" 2>/dev/null || true
launchctl bootstrap system "$plist"

echo "Dashledge Host Helper is running. Pair Dashledge with:"
echo "  sudo dashledge-helper pair --name \"<this Dashledge's name>\""
