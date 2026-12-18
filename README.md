<p align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" width="88" height="88" alt="">
</p>

<h1 align="center">Linekin</h1>

<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a></p>

<p align="center">Connect two computers over USB and share either computer’s internet connection.</p>

Use a Windows laptop to get a Linux computer online, or share a Linux computer’s internet connection with a Mac. Once the computers are paired, you can switch which one provides internet access without unplugging the cable.

If you only need a local network, keep the direct USB connection and leave internet sharing off. Both computers will keep using their existing internet connections.

![Linekin desktop showing a direct USB connection between a Mac and Linux, with options to share either computer’s network](docs/screenshots/linekin-desktop.png)

## Which computers can connect?

At least one computer must support USB device mode so it can act as a USB network adapter, much like a phone with USB tethering enabled. A USB-C connector alone doesn’t tell you whether a computer supports this mode.

| Computers | Direct connection and pairing | Internet sharing | Requirements |
| --- | --- | --- | --- |
| Mac ↔ Linux | ✅ Verified | ✅ Verified both ways | USB-C to USB-C data cable. The Mac acts as the USB network adapter. |
| Windows ↔ Linux | ✅ Verified | ✅ Verified both ways | USB-A to USB-C data cable. The Linux device must support USB device mode and have NCM configured. |
| Mac ↔ Windows | ✅ Verified | Untested | Currently requires a test-signed Apple NCM driver on Windows. |
| Linux ↔ Linux | Untested | Untested | One computer must support USB device mode and have NCM configured. |
| Mac ↔ Mac | Untested | Untested | Connectivity over a standard USB cable remains unconfirmed. |
| Windows ↔ Windows | Unsupported | Unsupported | Linekin can’t yet make a Windows computer act as a USB network adapter. |

These results cover standard USB data cables only. Thunderbolt and USB4 host-to-host networking are outside the scope of these tests.

<details>
<summary>Driver requirements and known limitations</summary>

- **Mac and Linux** passed internet sharing tests in both directions. Since the Linux test machine switched to the new userspace NCM driver, only the direct connection has been verified. Sharing still needs to be retested in both directions. In one test where the Mac received internet access, a system authorization timeout prevented automatic network recovery after disconnection.
- **Windows and Linux** were tested using the CLI. Windows used the built-in `UsbNcm` driver. On the Linux test device, we enabled dual-role mode (DRD) in the BIOS, loaded `g_ncm` manually, and let NetworkManager manage the USB interface. Sharing from Linux also required `dnsmasq`. If Wi-Fi is connected, Linux may still route traffic over Wi-Fi first.
- **Mac and Windows** have only been tested for CLI pairing, direct connections, and reconnecting without a code. The Windows test machine had test-signing mode enabled. An officially signed driver package is not yet available.

</details>

## Get started

1. Connect the computers with a USB data cable and open Linekin on both.
2. Select the other computer by name. Compare the six-digit security codes and approve pairing on both computers only if the codes match. You can reconnect to a trusted computer without checking the code again.
3. To share internet access, open **Peer network sharing** and choose **Share this computer's network** or **Receive the peer's network**. Approve the request on the other computer.

If the other computer doesn’t appear, open **Settings → Connection diagnostics** on both computers. Check that each has a USB network interface with a link-local IPv6 address.

## Preview downloads

Check [GitHub Releases](https://github.com/SillyBeee/Linekin/releases) for available downloads. Preview builds target Apple silicon Macs, Windows x64, and Linux (amd64 and arm64). The Linux desktop and CLI are packaged separately as Debian packages built on Ubuntu 22.04. Releases include SHA-256 checksums.

The macOS and Windows preview builds are not signed for distribution. Connecting Windows to a Mac over USB requires a separate Apple NCM driver. To use userspace NCM with the Linux CLI, install matching versions of the CLI and NCM Debian packages. Check the release notes for tested hardware and internet sharing support.

To bump the release version, edit `[workspace.package].version` in the root [Cargo.toml](Cargo.toml), then run `cargo check --workspace` and commit the updated `Cargo.lock` with the manifest.

Developers can run **Release artifacts** manually in GitHub Actions to build candidates. Pushing a tag that matches the app version (for example, `v0.1.0` for version `0.1.0`) builds all platforms. Once the checks pass, the workflow creates a draft prerelease with checksums. Review the packages and hardware test results before publishing the draft.

## Run from source

The [backend architecture and source index](backends/README.md) covers USB implementations, platform-specific network management, and tests.

The desktop app requires stable Rust, Node.js 24, pnpm 10.34.3, and the [Tauri 2 system dependencies](https://v2.tauri.app/start/prerequisites/). Run these commands from the repository root:

```sh
pnpm install --frozen-lockfile
pnpm --filter @linekin/desktop tauri dev
```

### Command line

You can build the CLI independently without Node.js or the desktop app. Build it, list available USB network interfaces, and inspect the USB configuration:

```sh
cargo build --release --locked -p linekin-cli
./target/release/linekin links
./target/release/linekin usb inspect --json
```

Run `start` on both computers, replacing `usb0` with the local interface name on each one. If the desktop app is using the same identity, quit it first.

```sh
./target/release/linekin start -i usb0
```

Once connected, enter `request supplier` to share this computer’s internet connection or `request receiver` to use the other computer’s connection. Enter `help` for approval and cancellation commands or `stop` to end the session.

On Windows and Linux, you can control internet sharing from the CLI. On macOS, sharing requires the desktop app’s privileged helper. For unattended operation on Linux, see `linekin serve --help`.
