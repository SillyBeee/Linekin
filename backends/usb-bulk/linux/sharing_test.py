"""Exercise local services in nettest namespaces only, without host DHCP hooks."""

import subprocess as sp
import tempfile
import time
from pathlib import Path


def services(ns, supplier, receiver):
    gateway = f"192.0.2.{supplier}"
    client = f"192.0.2.{receiver}"
    server = ns(supplier)
    peer = ns(receiver)
    with tempfile.TemporaryDirectory() as tmp:
        hook = Path(tmp) / "lease"
        hook.write_text("""#!/bin/sh
if [ "$1" = bound ]; then
    echo "$ip $router $dns"
    ip address replace "$ip/30" dev lk-usb0
    ip route add default via "$router" dev lk-usb0
fi
""")
        hook.chmod(0o700)
        key, cert = str(hook) + ".key", str(hook) + ".crt"
        sp.run(
            [
                "openssl",
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-days",
                "1",
                "-subj",
                "/CN=bulk.test",
                "-addext",
                "subjectAltName=DNS:bulk.test",
                "-keyout",
                key,
                "-out",
                cert,
            ],
            check=True,
            stderr=sp.DEVNULL,
        )
        sp.check_call(peer + "ip -4 addr flush dev lk-usb0".split())
        children = []
        try:
            children.append(
                sp.Popen(
                    server
                    + [
                        "dnsmasq",
                        "-k",
                        "-C",
                        "/dev/null",
                        "--no-resolv",
                        "--no-hosts",
                        "--bind-interfaces",
                        "-i",
                        "lk-usb0",
                        "--leasefile-ro",
                        "--pid-file=",
                        "--dhcp-authoritative",
                        f"--dhcp-range={client},{client},255.255.255.252,5m",
                        f"--address=/bulk.test/{gateway}",
                    ]
                )
            )
            children.append(
                sp.Popen(
                    server
                    + [
                        "openssl",
                        "s_server",
                        "-www",
                        "-accept",
                        gateway + ":8443",
                        "-key",
                        key,
                        "-cert",
                        cert,
                    ],
                    stdout=sp.DEVNULL,
                )
            )
            time.sleep(0.4)
            lease = sp.check_output(
                peer
                + [
                    "busybox",
                    "udhcpc",
                    "-n",
                    "-q",
                    "-f",
                    "-i",
                    "lk-usb0",
                    "-s",
                    str(hook),
                    "-t",
                    "3",
                    "-T",
                    "2",
                ],
                timeout=12,
                text=True,
            )
            assert f"{client} {gateway} {gateway}" in lease, lease
            route = sp.check_output(peer + "ip route show default".split(), text=True)
            assert f"default via {gateway} dev lk-usb0" in route
            ip = sp.check_output(
                peer + ["dig", "-b", client, "@" + gateway, "bulk.test", "+short"],
                text=True,
            ).strip()
            assert ip == gateway
            sp.run(
                peer
                + [
                    "curl",
                    "-fsS",
                    "--noproxy",
                    "*",
                    "--interface",
                    "lk-usb0",
                    "--max-time",
                    "5",
                    "--cacert",
                    cert,
                    "--resolve",
                    f"bulk.test:8443:{ip}",
                    "https://bulk.test:8443/",
                ],
                stdout=sp.DEVNULL,
                check=True,
            )
            print(
                f"{supplier} -> {receiver} DHCP {client}, gateway/DNS {gateway}, HTTPS OK"
            )
        finally:
            for p in children:
                p.terminate()
                p.wait()
            sp.check_call(peer + "ip -4 addr flush dev lk-usb0".split())
            sp.check_call(
                peer + ["ip", "address", "add", client + "/30", "dev", "lk-usb0"]
            )
            assert not sp.check_output(peer + "ip route show default".split())
