#!/usr/bin/env bash
# Grant the active desktop user access to Oink's Linux input backend.
#
#   sudo packaging/linux/install-input-permissions.sh
#
# Installs a udev rule that tags /dev/input/event* and /dev/uinput with
# systemd-logind's uaccess ACL. No group membership or re-login is required.
set -euo pipefail

if [[ ${EUID} -ne 0 ]]; then
    echo "run as root: sudo $0" >&2
    exit 1
fi

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
rule_source="$here/71-oink-input.rules"
rule_target=/etc/udev/rules.d/71-oink-input.rules

if [[ ! -f "$rule_source" ]]; then
    echo "missing $rule_source" >&2
    exit 1
fi

install -D -m 0644 "$rule_source" "$rule_target"
udevadm control --reload-rules
udevadm trigger --subsystem-match=input
udevadm trigger --subsystem-match=misc

echo "installed $rule_target"
echo "uinput: $(ls -l /dev/uinput 2>/dev/null || echo missing)"
echo "input devices: $(ls /dev/input/event* 2>/dev/null | wc -l)"
echo
echo "Restart Oink (or reconnect the keyboard/mouse) to pick up the ACL."
echo "Note: this grants the active user's processes read access to local input"
echo "devices, which is what a software KVM requires. To revoke it:"
echo "  sudo rm $rule_target && sudo udevadm control --reload-rules"
