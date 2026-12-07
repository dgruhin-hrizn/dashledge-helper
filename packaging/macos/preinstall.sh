#!/bin/sh
# The .pkg's preinstall script: stops a running daemon before its files are replaced.
launchctl bootout system /Library/LaunchDaemons/com.dashledge.helper.plist 2>/dev/null || true
exit 0
