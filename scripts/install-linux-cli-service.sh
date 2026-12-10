#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "Usage: sudo $0 LINEKIN_BINARY INTERFACE PEER_IPV6 TRUSTED_PIN [supplier|receiver]" >&2
}

if [[ "$#" -lt 4 || "$#" -gt 5 ]]; then
    usage
    exit 2
fi
if [[ "$(uname -s)" != Linux || "$EUID" != 0 || ! -d /run/systemd/system ]]; then
    echo "Run as root on a Linux system booted with systemd." >&2
    exit 1
fi

binary=$1
interface=$2
peer=$3
pin=$4
role=${5:-}
if [[ ! "$interface" =~ ^[[:alnum:]_.-]{1,15}$ ||
      ! "$peer" =~ ^[0-9a-fA-F:]+$ ||
      ! "$pin" =~ ^[0-9a-f]{64}$ ||
      ( -n "$role" && "$role" != supplier && "$role" != receiver ) ]]; then
    usage
    exit 2
fi
if [[ ! -f "$binary" || ! -x "$binary" ]]; then
    echo "Expected the path to a built linekin executable." >&2
    exit 1
fi
binary=$(realpath -- "$binary")
directory=/var/lib/linekin-cli
unit=/etc/systemd/system/linekin-cli.service
installed=/usr/local/libexec/linekin-cli
if ! "$binary" trust list --data-dir "$directory" | grep -Fx "$pin" >/dev/null; then
    echo "Pair this peer using the service identity in $directory before installing." >&2
    exit 1
fi

systemctl stop linekin-cli.service 2>/dev/null || {
    if [[ -e "$unit" ]]; then
        echo "Could not stop the existing Linekin service." >&2
        exit 1
    fi
}
install -d -o root -g root -m 0700 "$directory"
install -d -m 0755 "$(dirname "$installed")"
if [[ "$binary" != "$installed" ]]; then
    install -o root -g root -m 0755 "$binary" "$installed"
fi

approval=
if [[ -n "$role" ]]; then
    approval=" --allow $role"
fi
cat >"$unit" <<UNIT
[Unit]
Description=Linekin USB direct link CLI
Wants=NetworkManager.service
After=NetworkManager.service linekin-ncm.service

[Service]
Type=simple
ExecStart=$installed session serve --data-dir $directory --interface $interface --peer $peer --pin $pin$approval
Restart=on-failure
RestartSec=5s
TimeoutStopSec=180s
UMask=0077

[Install]
WantedBy=multi-user.target
UNIT

systemctl daemon-reload
systemctl enable --now linekin-cli.service
systemctl is-active linekin-cli.service
