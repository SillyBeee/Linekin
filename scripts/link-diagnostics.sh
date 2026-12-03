#!/bin/sh
# Collect local link information without changing system settings.
set -eu

case $(uname -s) in
  Darwin)
    printf '\nThunderbolt / USB4 topology\n'
    system_profiler -detailLevel mini SPThunderboltDataType
    printf '\nNetwork hardware ports\n'
    networksetup -listallhardwareports
    printf '\nInterface addresses and link status\n'
    ifconfig -a
    ;;
  Linux)
    printf '\nThunderbolt / USB4 devices\n'
    for device in /sys/bus/thunderbolt/devices/*; do
      if [ -e "$device" ]; then printf '%s\n' "${device##*/}"; fi
    done
    printf '\nInterface addresses and link status\n'
    ip -brief address || exit 1
    if command -v nmcli >/dev/null 2>&1; then
      printf '\nNetworkManager devices\n'
      nmcli device status
    fi
    ;;
  *)
    printf 'Link diagnostics currently support macOS and Linux.\n' >&2
    exit 2
    ;;
esac
