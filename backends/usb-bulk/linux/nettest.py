"""Root-only isolated TAP integration test. Never enters a production network."""

import fcntl
import hashlib
import os
import socket
import struct
import subprocess as sp
import sys
import time
from pathlib import Path


def endpoint(side, wire):
    for kind in ("mnt", "net"):
        if (
            os.stat(f"/proc/self/ns/{kind}").st_ino
            == os.stat(f"/proc/{os.getppid()}/ns/{kind}").st_ino
        ):
            raise RuntimeError("isolated namespaces required")
    fd = os.open("/dev/net/tun", os.O_RDWR)
    fcntl.ioctl(fd, 0x400454CA, struct.pack("16sH22x", b"lk-usb0", 0x9002))
    os.set_inheritable(fd, True)
    if "LK_TEST_CLI" in os.environ:
        from run import publish
        from types import SimpleNamespace
        from contextlib import ExitStack

        sp.check_call("mount -t tmpfs tmpfs /run".split())
        sp.check_call("mount -t sysfs sysfs /sys".split())
        Path("/run/linekin-bulk").mkdir(mode=0o755)
        os.umask(0o022)
        publish(
            ExitStack(),
            SimpleNamespace(role="host" if side == "1" else "device", port="test"),
        )
    else:
        sp.check_call("ip link set lk-usb0 mtu 1500 up".split())
    sp.check_call(f"ip address add 192.0.2.{side}/30 dev lk-usb0".split())
    sp.check_call(f"ip -6 address add fe80::{side}/64 dev lk-usb0 nodad".split())
    os.execv(
        "./bridge",
        [
            "bridge",
            "device",
            wire,
            wire,
            "socket-host" if side == "1" else "-",
            str(fd),
        ],
    )


def stream(role, dst):
    digest = hashlib.sha256()
    with socket.socket() as s:
        s.settimeout(45)
        if role == "recv":
            s.bind((dst, 45001))
            s.listen()
            print("listening", flush=True)
            conn, _ = s.accept()
            with conn:
                while data := conn.recv(262144):
                    digest.update(data)
        else:
            s.connect((dst, 45001))
            for _ in range(1024):
                data = os.urandom(1048576)
                digest.update(data)
                s.sendall(data)
    print(digest.hexdigest())


def test():
    a, b = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
    processes = []
    try:
        for i, s in enumerate([a, b], 1):
            processes.append(
                sp.Popen(
                    [
                        "unshare",
                        "-mn",
                        "--propagation",
                        "private",
                        "python3",
                        __file__,
                        str(i),
                        str(s.fileno()),
                    ],
                    pass_fds=[s.fileno()],
                    stdout=sp.PIPE,
                )
            )
            s.close()
        for p in processes:
            if "LK_TEST_CLI" in os.environ:
                assert p.stdout.readline().startswith(b"ready ")
            assert p.stdout.readline().startswith(b"256 bidirectional")

        def ns(n):
            return ["nsenter", "-m", "-n", "-t", str(processes[n - 1].pid)]

        for src, dst in [(1, 2), (2, 1)]:
            ip = f"192.0.2.{dst}"
            for addr in (ip, f"fe80::{dst}"):
                sp.run(
                    ns(src)
                    + [
                        "ping",
                        "-I",
                        "lk-usb0",
                        "-q",
                        "-i",
                        "0.01",
                        "-c",
                        "100",
                        "-w",
                        "10",
                        "-W",
                        "1",
                        addr,
                    ],
                    check=True,
                )
            if "--full" not in sys.argv:
                continue

            def usage(p):
                d = Path(f"/proc/{p.pid}/stat").read_text().split()
                return (int(d[13]) + int(d[14])) / os.sysconf("SC_CLK_TCK")

            cpu = list(map(usage, processes))
            with sp.Popen(
                ns(dst) + ["python3", __file__, "recv", ip], stdout=sp.PIPE
            ) as receiver:
                assert receiver.stdout.readline()
                t = time.monotonic()
                expected = sp.check_output(ns(src) + ["python3", __file__, "send", ip])
                assert receiver.stdout.readline() == expected and receiver.wait() == 0
                elapsed = time.monotonic() - t
                print(
                    src,
                    dst,
                    expected.decode().strip(),
                    round(8589.934592 / elapsed, 1),
                    "Mbps",
                )
                for p, c in zip(processes, cpu):
                    peak = next(
                        l
                        for l in Path(f"/proc/{p.pid}/status").read_text().splitlines()
                        if l.startswith("VmHWM")
                    )
                    print(
                        p.pid, round((usage(p) - c) * 100 / elapsed, 1), "% CPU", peak
                    )
        if "--full" in sys.argv:
            from sharing_test import services

            services(ns, 1, 2)
            services(ns, 2, 1)
        if "LK_TEST_CLI" in os.environ:
            from cli_test import exercise

            exercise(ns)
        processes[0].kill()
        assert processes[1].wait(timeout=5) != 0
    finally:
        for p in processes:
            p.kill()
            p.wait()


if __name__ == "__main__":
    if len(sys.argv) == 3:
        (stream if sys.argv[1] in ("recv", "send") else endpoint)(*sys.argv[1:])
    else:
        test()
