#!/bin/sh
# Installs Dashledge Host Helper as a systemd service. Run as root from the release folder:
#   sudo ./install.sh
# It copies the binary to /usr/local/bin, adds the dashledge-helper user and starts the service.
# Nothing is downloaded. Prefer the .deb or .rpm where your system takes one.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
[ "$(id -u)" = 0 ] || { echo "Run this as root: sudo $0" >&2; exit 1; }
command -v systemctl >/dev/null || { echo "This installer needs systemd." >&2; exit 1; }

echo "Installing /usr/local/bin/dashledge-helper"
install -m 0755 "$here/dashledge-helper" /usr/local/bin/dashledge-helper
echo "Adding the dashledge-helper system user"
install -m 0644 "$here/dashledge-helper.sysusers" /usr/lib/sysusers.d/dashledge-helper.conf
systemd-sysusers /usr/lib/sysusers.d/dashledge-helper.conf
echo "Installing and starting dashledge-helper.service"
# The unit names /usr/bin, where the .deb and .rpm put the binary; a hand install uses /usr/local/bin.
sed 's#/usr/bin/dashledge-helper#/usr/local/bin/dashledge-helper#' "$here/dashledge-helper.service" > /etc/systemd/system/dashledge-helper.service
chmod 0644 /etc/systemd/system/dashledge-helper.service
systemctl daemon-reload
systemctl enable --now dashledge-helper.service

echo
echo "Running. Pair Dashledge with:"
echo "  sudo dashledge-helper pair --name \"<this Dashledge's name>\""
echo "If a firewall is on, allow TCP 7820 from your local network only, for example:"
echo "  sudo ufw allow from 192.168.0.0/16 to any port 7820 proto tcp"
echo "  sudo firewall-cmd --permanent --add-rich-rule='rule family=ipv4 source address=192.168.0.0/16 port port=7820 protocol=tcp accept' && sudo firewall-cmd --reload"
