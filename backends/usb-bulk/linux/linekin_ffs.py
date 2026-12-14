"""Device side only. Bind a free UDC and expose FunctionFS endpoints."""
import os
from pathlib import Path
import select
import struct
import subprocess
import time

USB = Path("/sys/kernel/config/usb_gadget")


def descriptors():
    # FunctionFS v2, FS + HS. ep1 is IN, ep2 OUT, relative to host.
    body = struct.pack("<III", 3, 3, 3)
    for packet in (64, 512):
        body += bytes([9, 4, 0, 0, 2, 255, 0x4C, 1, 1])
        for addr in (0x81, 2):
            body += struct.pack("<BBBBHB", 7, 5, addr, 2, packet, 0)
    label = b"Linekin Bulk 1\0"
    return (
        struct.pack("<II", 3, len(body) + 8) + body,
        struct.pack("<IIIIH", 2, 18 + len(label), 1, 1, 0x409) + label,
    )


def directory(stack, path):
    path.mkdir()
    stack.callback(path.rmdir)
    return path


def opened(stack, path):
    fd = os.open(path, os.O_RDWR)
    stack.callback(os.close, fd)
    return fd


def gadget(stack, args, run):
    udc = Path("/sys/class/udc") / args.port
    if (udc / "function").read_text().strip() or (
        udc / "state"
    ).read_text().strip() != "not attached":
        raise RuntimeError("UDC busy")
    g = directory(stack, USB / "linekin-bulk")
    for key, value in zip(("idVendor", "idProduct"), args.id.split(":")):
        (g / key).write_text("0x" + value)
    (g / "max_speed").write_text("high-speed")
    strings = directory(stack, g / "strings/0x409")
    (strings / "manufacturer").write_text("Linekin")
    (strings / "product").write_text("Linekin Bulk 1")
    config = directory(stack, g / "configs/c.1")
    function = directory(stack, g / "functions/ffs.lkbulk")
    mount = directory(stack, run / "ffs")
    subprocess.check_call(["mount", "-t", "functionfs", "lkbulk", str(mount)])
    stack.callback(subprocess.check_call, ["umount", str(mount)])
    ctrl = opened(stack, mount / "ep0")
    for buf in descriptors():
        if os.write(ctrl, buf) != len(buf):
            raise RuntimeError("short descriptor write")
    link = config / "ffs.lkbulk"
    link.symlink_to(function)
    stack.callback(link.unlink)
    endpoints = [opened(stack, mount / name) for name in ("ep2", "ep1")]
    (g / "UDC").write_text(args.port)
    stack.callback((g / "UDC").write_text, "\n")
    deadline = time.monotonic() + 60
    while select.select([ctrl], [], [], max(0, deadline - time.monotonic()))[0]:
        event = os.read(ctrl, 12)[8]
        if event == 2:
            return endpoints
        if event not in (0, 6):
            raise RuntimeError(f"unexpected FunctionFS event {event}")
    raise TimeoutError("waiting for host enumeration")
