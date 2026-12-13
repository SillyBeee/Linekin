#!/bin/sh
# Snapshot only. No module loads, role swaps, USB resets or network changes.
set -eu
case $(uname -s) in
 Darwin)
    sysctl -n hw.model
    sw_vers -productVersion
    export LC_ALL=C
    ioreg -r -c AppleUSBDeviceNCM11Data -w0 |
        awk '/[+]-o (en|anpi)[0-9]+  <class/ {print $2}' |
        while read -r iface; do
            printf 'NCM %s ' "$iface"
            ifconfig "$iface" | awk '/status:/ {print $2; seen=1} END {if (!seen) print "unknown"}'
        done
    exit 0 ;;
 Linux) ;;
 *) echo "Only Linux and macOS supported" >&2; exit 1 ;;
esac
uname -r
for f in /sys/class/dmi/id/product_name /sys/class/dmi/id/bios_version; do
    if [ -r "$f" ]; then cat "$f"; fi
done
for dev in /sys/bus/pci/devices/*; do
    case $(cat "$dev/class" 2>/dev/null || true) in
        0x0c03*) ;;
        *) continue ;;
    esac
    driver=$(readlink "$dev/driver" || echo unbound)
    printf '%s %s:%s %s' "${dev##*/}" "$(cat "$dev/vendor")" "$(cat "$dev/device")" "${driver##*/}"
    if [ -r "$dev/dbc" ]; then printf ' dbc=%s' "$(cat "$dev/dbc")"; fi
    printf '\n'
done
for group in udc typec usb_role extcon; do
    found=no
    for dev in /sys/class/"$group"/*; do
        [ -d "$dev" ] || continue
        found=yes
        echo "$dev"
        for attr in name state function current_speed data_role power_role role; do
            f=$dev/$attr
            [ -r "$f" ] || continue
            access=read
            if [ -w "$f" ]; then access=rw; fi
            printf '  %s (%s) %s\n' "$attr" "$access" "$(cat "$f" 2>/dev/null || echo unavailable)"
        done
    done
    if [ "$found" = no ]; then echo "$group: no visible entries"; fi
done
