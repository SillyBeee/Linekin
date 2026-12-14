"""Use disposable identities only inside nettest's isolated mounts."""

import json
import os
import re
import subprocess as sp
import tempfile
from contextlib import ExitStack


def exercise(ns):
    with tempfile.TemporaryDirectory() as tmp:
        uid, gid = int(os.environ["SUDO_UID"]), int(os.environ["SUDO_GID"])
        os.chown(tmp, uid, gid)

        def command(i, *args):
            return ns(i) + [
                "setpriv",
                f"--reuid={uid}",
                f"--regid={gid}",
                "--clear-groups",
                "--no-new-privs",
                os.environ["LK_TEST_CLI"],
                *args,
            ]

        def both(args, confirm=False):
            with ExitStack() as stack:
                procs = []
                for i in (1, 2):
                    p = sp.Popen(
                        command(i, *args[i - 1], "-i", "lk-usb0", "-d", f"{tmp}/{i}"),
                        stdin=sp.PIPE,
                        stdout=sp.PIPE,
                        stderr=sp.PIPE,
                        text=True,
                    )
                    procs.append(p)
                    stack.callback(p.wait)
                    stack.callback(p.kill)
                if confirm:
                    codes = [p.stderr.readline().strip() for p in procs]
                    assert codes[0] == codes[1] and re.fullmatch(
                        r"Safety code: [0-9]{6}", codes[0]
                    ), "code mismatch"
                    for p in procs:
                        p.stdin.write(codes[0][-6:] + "\n")
                        p.stdin.flush()
                output = []
                for p in procs:
                    out, err = p.communicate(timeout=15)
                    assert p.returncode == 0, err
                    output.append(out)
                return output

        for i in (1, 2):
            info = json.loads(sp.check_output(command(i, "usb", "inspect", "--json")))
            assert info["links"][0]["backend"] == "UsbBulk", info
        peers = [json.loads(s)[0] for s in both([["scan", "-t", "3", "--json"]] * 2)]
        for action in ("pair", "connect"):
            both(
                [[action, "-a", p["address"], "-p", p["pin"]] for p in peers],
                action == "pair",
            )
            print("CLI", action, "OK")
