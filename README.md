<p align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" width="120" height="120" alt="Linekin 标志">
</p>

<h1 align="center">Linekin</h1>

<p align="center">用一根线连接两台电脑，让任意一端共享网络。</p>

<p align="center">
  <a href="https://github.com/SillyBeee/Linekin/actions/workflows/ci.yml">构建检查</a> ·
  <a href="https://github.com/SillyBeee/Linekin/issues">问题反馈</a>
</p>

## 项目简介

Linekin 提供桌面应用和独立 CLI，可通过 USB 网络接口连接 macOS、Windows 和 Linux 电脑。配对后，可以仅在两台电脑之间通信，也可以选择由任意一端共享互联网。仅直连时，Linekin 不会为该链路设置默认网关。

普通 USB 数据线直连需要一端作为 USB 主机，另一端能以设备模式提供 USB 网卡（CDC-NCM）。**供网方向可以切换，USB 角色无需交换。** 两台电脑如果都只能作为 USB 主机，仅靠普通 USB-C 数据线无法建立这条链路。

## 当前进度

### 普通 USB 数据线支持矩阵

| 设备组合 | 直连与配对 | 双向供网 | 测试条件与限制 |
| --- | --- | --- | --- |
| Windows 11 ↔ Linux（Steam Deck） | ✅ CLI 已验证 | ✅ CLI 已验证 | A-to-C 数据线，Windows 使用内置 `UsbNcm`，Deck 开启 DRD 并手动配置 `g_ncm` |
| macOS ↔ Linux（Ubuntu） | ✅ 已验证 | ✅ 双向已实测 | 普通 C-to-C 数据线。新版 [用户态 NCM 后端](packaging/linux-ncm/README.md) 的双向供网仍需复测 |
| macOS ↔ Windows 11 | ✅ CLI 已验证 | 两个方向均待验证 | 测试机开启了测试签名模式并安装了 [Apple NCM 候选驱动](tools/windows-ncm/README.md)，尚无正式签名安装包 |
| Linux ↔ Linux | 待验证 | 待验证 | 需一端支持 USB 设备模式并提供 NCM 网卡 |
| macOS ↔ macOS | 待验证 | 待验证 | 尚未确认普通 USB 线下能否建立 NCM 链路 |
| Windows ↔ Windows | 暂不支持 | 暂不支持 | 尚未实现 Windows 设备端 NCM |

“双向供网”表示两端轮流提供互联网连接。实测结果仅适用于对应的设备、软件版本和配置。

- **macOS ↔ Ubuntu**（2026-12-07）：两个方向均通过 USB 验证了 DHCP、DNS 和 HTTPS。Mac 供网时，控制连接中断后两端自动恢复；Ubuntu 供网时，Mac 曾因授权超时未能自动恢复网络。
- **macOS ↔ Windows 11**（2026-12-11）：两端通过 USB 互相 ping 通 IPv6 链路本地地址。CLI 完成了双向发现、六位码配对和免码重连，两端均显示 `connected=true mode=Direct`。这次测试只验证了安全直连，Mac 给 Windows 供网和 Windows 给 Mac 供网均待实测。
- **Windows 11 ↔ Steam Deck**（2026-12-14）：两个方向均通过 USB 访问了 HTTPS，取消共享后两端恢复原网络。Deck 供网需提供 `dnsmasq`；Deck 接收时 Wi-Fi 仍优先，测试请求显式绑定了 USB 网卡。该组合的桌面端共享和自动部署仍待验证。

详见 [Windows 与 Steam Deck 实测记录](tools/usb-role/README.md) 和 [macOS 与 Ubuntu 用户态 NCM 验收记录](docs/linux-ncm-acceptance.md)。通过 Thunderbolt 或 USB4 建立的主机间网络不在上表范围内。

## 软件界面

![Mac 上的 Linekin 连接页，显示已连接的 Ubuntu 设备、两端 USB 地址和供网方向按钮](docs/screenshots/linekin-desktop.png)

图为 macOS 深色模式下的实机截图。收起设备侧栏后，Apple 和 Ubuntu 标识与主菜单两端的设备对应。蓝色连线下的「USB 直连」表示当前连接模式；要共享互联网，可在「协同供网」中选择供网方向。

## 使用桌面端

1. 接好直连线，在两端打开 Linekin。首次配对时，核对两台设备显示的六位数字，一致后在两端批准。
2. 主界面显示所选 USB 接口和两端的 USB IPv4。点击侧栏中的设备名称可查看系统、内核、CPU、GPU、内存和存储。已信任设备重连后会通过认证连接重新交换资料。
3. 需要共享互联网时，在主界面选择「由本机供网」或「由对端供网」，按另一端的提示确认。点击侧栏顶部的 Linekin 标志可返回主界面。

在「设置 → 连接诊断」中，可以依次查看 USB 链路、设备发现和共享 TLS 通道的进度，并核对所选接口、网络后端和两端 IPv4 地址。「设置 → 关于」显示当前应用版本、平台和处理器架构。macOS 版使用系统原生关闭、最小化和全屏按钮。关闭窗口默认将应用隐藏到后台；稍后点击 Dock 中的 Linekin 会重新显示主窗口。

Ubuntu 用户请从已登录的图形桌面启动应用，以便 NetworkManager 使用该桌面会话的授权。若只有一个已激活的候选接口具有 IPv6 链路本地地址，桌面端会自动选择它；否则请手动选择。地址、连通性与权限排查见[直连链路检查](docs/direct-link-check.md)。

Linux `.deb` 版对新接入的 Apple `05ac:1905` 默认使用 [Linekin 用户态 CDC-NCM 后端](packaging/linux-ncm/README.md)，无需临时内核模块。安装前已建立的原生连接不会被立即拆除；要切换，请先停止共享，再拔插 USB。若同时出现两张可用 TAP，请在桌面端选择连接接口。其他 USB 设备不受此策略影响，原生 `cdc_ncm` 保留为回退。之前的[双机验收记录](docs/linux-ncm-acceptance.md)验证了用户态数据通路，不等同于新版安装流程的真机验收。

## 从源码运行

准备 Node.js 24、[根清单指定版本的 pnpm](package.json)、Rust stable 及对应平台的 [Tauri 2 系统依赖](https://v2.tauri.app/start/prerequisites/)。

```sh
git clone https://github.com/SillyBeee/Linekin.git
cd Linekin
pnpm install --frozen-lockfile
pnpm --filter @linekin/desktop tauri dev
```

### 构建与检查

```sh
pnpm --filter @linekin/desktop tauri build --debug --no-bundle -- --locked
cargo test --workspace --locked
```

### CLI

帮助根据系统语言显示中文或英文，可用 `--lang zh` 或 `--lang en` 切换。各命令支持 `--help`，持续会话中输入 `help` 查看交互命令。

独立 CLI 二进制为 `target/debug/linekin`，可在未安装桌面应用的机器上运行。默认读取当前用户的 Linekin 身份与信任记录。Linux 使用 `$XDG_DATA_HOME/app.linekin.desktop` 或 `~/.local/share/app.linekin.desktop`，macOS 使用 `~/Library/Application Support/app.linekin.desktop`。自定义目录可通过 `-d`（`--data-dir`）或 `LINEKIN_DATA_DIR` 指定。GUI 和 CLI 共用身份时，先退出正在运行并持有该身份的进程。设备和接口诊断、信任列表可同时读取。

```sh
cargo build --locked -p linekin-cli --bin linekin
target/debug/linekin --help
target/debug/linekin links --json
target/debug/linekin info --json
target/debug/linekin pin
target/debug/linekin peers
```

连接 USB 后，两端同时执行 `linekin scan -i IFACE`，也可以由一端在桌面应用中发起扫描。用发现结果中的对端 IPv6 和 PIN，在两端执行 `linekin pair -i IFACE -a PEER_IPV6 -p PEER_PIN`，或在桌面端选择该设备。比较两端显示的同组六位数字，再分别确认。已信任设备可用 `linekin connect -i IFACE -a PEER_IPV6 -p PEER_PIN` 重新认证。可用 `linekin forget PEER_PIN` 撤销信任。原有多级命令和长参数仍可使用。

Linux CLI 会为选定的用户态 NCM 接口准备临时 IPv4 直连配置，退出会话后恢复原状态。需要 NetworkManager 网络控制权限。

在交互终端运行 `linekin start -i IFACE` 即可持续发现对端。唯一可信设备自动连接，首次配对选择设备并在双方确认相同的六位码。短暂意外断线时会在约 15 秒内尝试重连，主动退出、接口变化或重连超时后显示连接中断。共享身份时请先退出 GUI。也可以显式指定地址和 PIN。

在 Linux 和 Windows 上，分别用本机接口和对端参数运行 `linekin start`，也可以让一端使用桌面端。CLI 的 `status` 会显示连接状态、审批状态和请求 ID。用 `request supplier` 提议供网，或用 `request receiver` 请求对端供网。接收请求的一端用 `approve ID supplier|receiver yes|no` 回复，角色填写该端在 `status` 中看到的角色。用 `cancel ID` 取消请求，用 `stop` 结束会话并恢复网络。关闭标准输入也会触发会话清理。Linux 还支持通过 Ctrl-C 或 SIGTERM 结束会话并清理配置。

macOS 的 CLI 可完成诊断、发现、配对和可信认证。供网与接收需要桌面应用内的系统授权组件。Windows 通过系统的 Internet 连接共享（ICS）供网，通过 DHCP 接收网络，更改网络配置时可能提示管理员授权。

#### Debian / Ubuntu 安装 CLI 和用户态 NCM

在目标架构的 Linux 构建机上准备好 CLI 二进制和 `build-essential pkg-config libusb-1.0-0-dev` 后，运行 `scripts/debian/build-cli-packages target/release/linekin dist`。将生成的两个同架构 deb 放在同一目录，在无桌面版的目标机上一起安装：

```sh
sudo apt install ./linekin-cli_*.deb ./linekin-ncm_*.deb
systemctl is-active linekin-ncm.service
linekin links
```

已安装包含 NCM 后端的 Linekin 桌面 deb 时，只安装 CLI deb 即可复用桌面包的 helper。服务启动后插入匹配的 USB 设备，再检查接口。首次配对和无人值守共享服务另行配置。

#### Linux 无人值守服务

服务使用自己的 root 身份目录 `/var/lib/linekin-cli`，并运行现有 NetworkManager 共享后端。USB 接口需要可用的 IPv6 链路本地地址。要启用供网或接收，该接口还需要由 NetworkManager 管理，可用 `linekin links --json` 检查。先用该目录完成一次配对。在另一端使用平常的身份目录，同时完成六位码确认。

```sh
cargo build --release --locked -p linekin-cli --bin linekin
sudo target/release/linekin pin -d /var/lib/linekin-cli
sudo target/release/linekin pair -d /var/lib/linekin-cli -i IFACE -a PEER_IPV6 -p PEER_PIN
sudo scripts/install-linux-cli-service.sh target/release/linekin IFACE PEER_IPV6 PEER_PIN supplier
```

安装器启用 `linekin-cli.service`。末尾角色限制服务接受的本机角色，可填 `supplier` 或 `receiver`。省略角色时，服务只维持可信直连通道并拒绝共享请求。用 `journalctl -u linekin-cli.service` 查看连接和审批日志，用 `sudo systemctl disable --now linekin-cli.service` 停用服务。

### Ubuntu 离线构建桌面端

在仓库根目录执行。先安装系统依赖并缓存锁文件指定的 Cargo 依赖；`--offline` 不会下载缺失的依赖。如果前端在另一台机器构建，请同步整个最新的 `apps/desktop/dist`，不要只复制 HTML 或与旧资源混合。

```sh
pnpm --filter @linekin/desktop build
cargo build --offline --locked --target-dir target/offline-gui -p linekin-desktop --bin linekin-desktop --features tauri/custom-protocol
```

在图形会话中启动 `target/offline-gui/debug/linekin-desktop`。

只验证发现时，无需点击供网按钮。用 `ip -6 -o addr show scope link` 核对界面显示的接口与地址，再运行 `ss -6 -uanp`：查找同一 `linekin-desktop` PID 的 UDP `43951` 发现端口和绑定到 `%接口名` 的扫描套接字。扫描套接字可能短暂出现；单独看到 `[::]:43951` 不能证明选择了哪张网卡。

## 仓库结构

| 目录 | 职责 |
| --- | --- |
| [`apps/desktop`](apps/desktop) | React / TypeScript 界面和 Tauri 2 桌面入口 |
| [`apps/cli`](apps/cli) | 独立命令行入口 |
| [`crates/linekin-core`](crates/linekin-core) | GUI 与 CLI 共用身份、信任、发现与共享会话 |
| [`crates/link-core`](crates/link-core) | 设备配对、连接协议和切换状态逻辑 |
| [`crates/platform-net`](crates/platform-net) | 系统网卡配置与网络共享适配 |

## 反馈与贡献

欢迎在 [GitHub Issues](https://github.com/SillyBeee/Linekin/issues) 报告问题或分享硬件兼容性结果。涉及直连时，请附上两端的系统版本、机型、端口和线材规格，以及系统是否识别到了直连网卡。双向供网和配置恢复需要两端接线验证。运行只读诊断脚本对比接线前后的接口状态，步骤见[直连链路检查](docs/direct-link-check.md)。

<details>
<summary>Ubuntu 环境检查</summary>

```sh
lsb_release -ds
uname -smr
for tool in node pnpm rustc cargo; do
  if command -v "$tool" >/dev/null 2>&1; then
    "$tool" --version
  else
    printf '%s: 未安装或不在 PATH 中\n' "$tool"
  fi
done
pkg-config --modversion gtk+-3.0 webkit2gtk-4.1
```

</details>
