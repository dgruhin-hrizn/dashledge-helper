#!/bin/sh
# Removes Dashledge Host Helper. Its tokens and CA go too, so every paired Dashledge loses access.
set -eu
[ "$(id -u)" = 0 ] || { echo "Run this as root: sudo $0" >&2; exit 1; }
systemctl disable --now dashledge-helper.service 2>/dev/null || true
rm -f /etc/systemd/system/dashledge-helper.service /usr/local/bin/dashledge-helper /usr/lib/sysusers.d/dashledge-helper.conf
systemctl daemon-reload
rm -rf /var/lib/dashledge-helper /etc/dashledge-helper
userdel dashledge-helper 2>/dev/null || true
echo "Dashledge Host Helper is removed."
