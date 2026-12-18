<p align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" width="88" height="88" alt="">
</p>

<h1 align="center">Linekin</h1>

<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

<p align="center">用 USB 数据线直连两台电脑，共享其中一台的网络。</p>

Linekin 可以让 Linux 电脑通过 Windows 笔记本上网，也可以把 Linux 电脑的网络共享给 Mac。两台电脑配对后，随时可以换一端供网，不用重新插线。

只需要局域网连接时，选择「仅直连」即可保留两边原来的上网方式。

![Linekin 桌面端：Mac 与 Linux 已通过 USB 直连，可选择由哪一端供网](docs/screenshots/linekin-desktop.png)

## 哪些电脑可以直连？

和手机通过 USB 共享网络一样，两台电脑中至少有一台要支持 USB 设备模式，能充当一张 USB 网卡。光看 USB-C 接口的外形无法判断是否支持。

| 设备组合 | 直连与配对 | 共享上网 | 连接条件 |
| --- | --- | --- | --- |
| Mac ↔ Linux | ✅ 已验证 | ✅ 双向已验证 | C-to-C 数据线，Mac 提供 USB 网卡 |
| Windows ↔ Linux | ✅ 已验证 | ✅ 双向已验证 | A-to-C 数据线，Linux 设备需支持 USB 设备模式并配置 NCM |
| Mac ↔ Windows | ✅ 已验证 | 待验证 | 目前需要测试签名的 Apple NCM 驱动 |
| Linux ↔ Linux | 待验证 | 待验证 | 一端需支持 USB 设备模式并配置 NCM |
| Mac ↔ Mac | 待验证 | 待验证 | 尚未确认普通 USB 线能否建立连接 |
| Windows ↔ Windows | 暂不支持 | 暂不支持 | Linekin 还不能让 Windows 充当 USB 网卡 |

以上结果仅适用于普通 USB 数据线，不涵盖 Thunderbolt 或 USB4 主机间组网。

<details>
<summary>驱动要求和已知限制</summary>

- **Mac 与 Linux** 已实测双向供网。Linux 测试机换用新版用户态 NCM 驱动后，已验证直连，双向供网还需复测。Mac 接收网络时，曾因系统授权超时未能在断线后自动恢复。
- **Windows 与 Linux** 使用命令行完成测试。Windows 使用内置的 `UsbNcm` 驱动。测试时，我们在 Linux 设备的 BIOS 中开启了双角色模式（DRD），手动加载 `g_ncm`，并让 NetworkManager 管理 USB 网卡。Linux 端供网还需要 `dnsmasq`。如果同时连着 Wi-Fi，流量可能仍优先走 Wi-Fi。
- **Mac 与 Windows** 只验证了命令行配对、直连和免码重连。测试机启用了 Windows 测试签名模式，目前还没有正式签名的驱动安装包。

</details>

## 开始使用

接好数据线，在两台电脑上打开 Linekin。选择对方的设备名，核对两边显示的六位安全码，确认一致后在两端批准配对。

要共享互联网，在「协同供网」里选择「由本机供网」或「由对端供网」，然后在另一台电脑上确认。下次连接已信任的设备时，无需再次核对安全码。

如果找不到对方，先打开「设置 → 连接诊断」，检查两端是否都出现了 USB 网卡和 IPv6 链路本地地址。

## 测试版下载

[GitHub Releases](https://github.com/SillyBeee/Linekin/releases) 提供已发布版本的下载链接。测试版构建目标包括 macOS Apple Silicon 应用、Windows x64 安装程序、Linux 的 amd64 / arm64 桌面 deb 与 CLI deb（在 Ubuntu 22.04 上构建），以及 SHA-256 校验文件。

macOS 和 Windows 测试版制品目前未做发行签名。Windows 与 Mac 的 USB 连接仍需要另行处理 Apple NCM 驱动。Linux CLI 使用用户态 NCM 时，需要同时安装同版本的 CLI 与 NCM deb。制品覆盖的实际硬件和供网能力以版本说明为准。

升级版本时，只需修改根目录 [Cargo.toml](Cargo.toml) 中 `[workspace.package]` 下的 `version`，运行 `cargo check --workspace` 后将自动更新的 `Cargo.lock` 一并提交。

开发者可以在 GitHub Actions 手动运行 **Release artifacts** 构建候选制品。推送与应用版本一致的标签（例如版本为 0.1.0 时使用 v0.1.0）会构建所有平台，验证通过后创建 GitHub 预发布草稿，并附上校验文件。检查制品及真机验收结果后，再发布草稿。

## 从源码运行

[后端架构与源码索引](backends/README.md)列出了各 USB 实现、平台网络管理和验证入口。

桌面端需要 Rust stable、Node.js 24、pnpm 10.34.3 和 [Tauri 2 系统依赖](https://v2.tauri.app/start/prerequisites/)。在仓库根目录运行：

```sh
pnpm install --frozen-lockfile
pnpm --filter @linekin/desktop tauri dev
```

### 命令行

CLI 可独立构建，不依赖 Node.js 或桌面应用。以下命令会编译 CLI 并列出可用的 USB 网卡。

```sh
cargo build --release --locked -p linekin-cli
./target/release/linekin links
./target/release/linekin usb inspect --json
```

在两端分别运行 `start`，用各自的网卡名替换下面的 `usb0`。如果桌面端正在使用同一身份，先退出桌面端。

```sh
./target/release/linekin start -i usb0
```

连接后输入 `request supplier` 让本机供网，或输入 `request receiver` 使用对方的网络。输入 `help` 查看审批和取消命令，输入 `stop` 结束会话。

Windows 和 Linux 可以在 CLI 里控制共享。macOS 共享网络需要桌面端的系统授权组件。Linux 无人值守运行可查看 `linekin serve --help`。
