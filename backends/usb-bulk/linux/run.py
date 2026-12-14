"""Foreground Linux test supervisor. Use a trusted build directory."""

import argparse
from contextlib import ExitStack
import fcntl
import os
from pathlib import Path
import re
import select
import signal
import socket
import struct
import subprocess
import sys

# Isolated Python (-I) omits the trusted supervisor directory from sys.path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from linekin_ffs import directory, gadget, opened

RUN = Path("/run/linekin-bulk")
NAME = "lk-usb0"
BRIDGE = Path(__file__).resolve().with_name("bridge")


def call(*args):
    subprocess.run(args, check=True)


def publish(stack, args):
    mac = "02:4c:4b:01:00:" + ("01" if args.role == "host" else "02")
    call(
        "ip",
        "link",
        "set",
        "dev",
        NAME,
        "address",
        mac,
        "alias",
        "linekin:bulk:v1",
        "mtu",
        "1500",
        "up",
    )
    index = socket.if_nametoindex(NAME)
    tmp = RUN / "link.tmp"
    tmp.write_text(f"{NAME}\n{index}\n{args.port}\n{mac}\n{args.role}\n")
    tmp.replace(RUN / "link")
    stack.callback((RUN / "link").unlink)
    print(f"ready {NAME} {index}", flush=True)


def stop(child):
    if child.poll() is None:
        child.kill()
    child.wait()


def main(args):
    if (
        not re.fullmatch(r"[0-9a-fA-F]{4}:[0-9a-fA-F]{4}", args.id)
        or any(int(x, 16) in (0, 65535) for x in args.id.split(":"))
        or args.id.lower() == "05ac:1905"
    ):
        raise ValueError("use an authorized test VID:PID")
    pattern = (
        r"[0-9]+-[0-9]+(?:\.[0-9]+)*"
        if args.role == "host"
        else r"[A-Za-z0-9_][A-Za-z0-9._-]*"
    )
    if not re.fullmatch(pattern, args.port):
        raise ValueError("invalid physical port")
    os.environ["PATH"] = "/usr/sbin:/usr/bin:/sbin:/bin"
    os.umask(0o022)
    with ExitStack() as stack:
        directory(stack, RUN)
        owner = RUN / "owner"
        owner.write_text(str(os.getpid()))
        stack.callback(owner.unlink)
        fds = []
        params = [*args.id.split(":"), args.port]
        if args.role == "device":
            fds = gadget(stack, args, RUN)
            params = [*map(str, fds), "-"]
        tap = -1
        if args.tap:
            tap = opened(stack, "/dev/net/tun")
            fcntl.ioctl(tap, 0x400454CA, struct.pack("16sH22x", NAME.encode(), 0x9002))
            fds.append(tap)
        child = subprocess.Popen(
            [BRIDGE, args.role, *params, str(tap)], pass_fds=fds, stdout=subprocess.PIPE
        )
        stack.callback(stop, child)
        if (
            not select.select([child.stdout], [], [], 30)[0]
            or not child.stdout.readline()
        ):
            raise RuntimeError("USB verification failed or timed out")
        print("USB verification passed", flush=True)
        if args.tap:
            publish(stack, args)
        if child.wait():
            raise RuntimeError("bridge disconnected")


def terminate(*_):
    raise SystemExit(143)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("role", choices=["host", "device"])
    parser.add_argument("id", help="authorized VID:PID")
    parser.add_argument("port", help="host topology path or free UDC")
    parser.add_argument("--tap", action="store_true")
    signal.signal(signal.SIGTERM, terminate)
    signal.signal(signal.SIGHUP, terminate)
    main(parser.parse_args())
