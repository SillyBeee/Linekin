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

Linekin 是一款面向 macOS、Windows 和 Linux 的桌面工具，目标是通过支持主机间组网的 Thunderbolt / USB4 链路连接两台电脑。普通 USB-C 端口和线材的外形相同，能否建立直连取决于两端硬件、线材和操作系统的支持。

桌面端提供三种模式：仅直连、由本机供网、由对端供网。仅直连时不通过该链路设置默认网关。

## 当前进度

macOS 与 Ubuntu 已在 USB CDC-NCM 链路上验证自动发现、配对和已信任设备重连。Ubuntu 有多个候选接口时，如果只有一个接口链路已激活且有 IPv6 链路本地地址，桌面端会自动选择它；如果仍无法唯一确定，请在界面选择接口。

界面显示“已发现 USB 对端”表示发现成功；“安全连接已建立 · 仅 USB 直连”表示两端已连接，但未共享互联网。双向供网与失败回滚已有实现；发现成功不能替代 DNS、HTTPS 或取消后恢复的真机验收。Windows 互通与安装包发布仍待验证。

## 软件界面

![Mac 上的 Linekin 连接页，显示已连接的 Ubuntu 设备、两端 USB 地址和供网方向按钮](docs/screenshots/linekin-desktop.png)

图为 macOS 深色模式下的实机截图。收起设备侧栏后，Apple 和 Ubuntu 标识与主菜单两端的设备对应。蓝色连线下的「USB 直连」表示当前连接模式；要共享互联网，可在「协同供网」中选择供网方向。

## 使用桌面端

1. 接好直连线，在两端打开 Linekin。首次配对时，核对两台设备显示的六位数字，一致后在两端批准。
2. 主界面显示所选 USB 接口和两端的 USB IPv4。点击侧栏中的设备名称可查看系统、内核、CPU、GPU、内存和存储。已信任设备重连后会通过认证连接重新交换资料。
3. 需要共享互联网时，在主界面选择「由本机供网」或「由对端供网」，按另一端的提示确认。点击侧栏顶部的 Linekin 标志可返回主界面。

在「设置 → 连接诊断」中，可以依次查看 USB 链路、设备发现和共享 TLS 通道的进度，并核对所选接口、网络后端和两端 IPv4 地址。「设置 → 关于」显示当前应用版本、平台和处理器架构。macOS 版使用系统原生关闭、最小化和全屏按钮。关闭窗口默认将应用隐藏到后台；稍后点击 Dock 中的 Linekin 会重新显示主窗口。

Ubuntu 用户请从已登录的图形桌面启动应用，以便 NetworkManager 使用该桌面会话的授权。地址、连通性与权限排查见[直连链路检查](docs/direct-link-check.md)。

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

### Ubuntu：不依赖开发服务器的 GUI 与 headless

在仓库根目录执行。先安装系统依赖并缓存锁文件指定的 Cargo 依赖；`--offline` 不会下载缺失的依赖。如果前端在另一台机器构建，请同步整个最新的 `apps/desktop/dist`，不要只复制 HTML 或与旧资源混合。

```sh
pnpm --filter @linekin/desktop build
cargo build --offline --locked --target-dir target/offline-gui -p linekin-desktop --bin linekin-desktop --features tauri/custom-protocol
cargo build --offline --locked --target-dir target/headless -p linekin-desktop --bin linekin-desktop
```

在图形会话中启动 `target/offline-gui/debug/linekin-desktop`。headless 使用另一个输出目录，避免覆盖 GUI；运行 `target/headless/debug/linekin-desktop --headless-sharing`（不附参数）仅打印用法。

只验证发现时，无需点击供网按钮。用 `ip -6 -o addr show scope link` 核对界面显示的接口与地址，再运行 `ss -6 -uanp`：查找同一 `linekin-desktop` PID 的 UDP `43951` 发现端口和绑定到 `%接口名` 的扫描套接字。扫描套接字可能短暂出现；单独看到 `[::]:43951` 不能证明选择了哪张网卡。

## 仓库结构

| 目录 | 职责 |
| --- | --- |
| [`apps/desktop`](apps/desktop) | React / TypeScript 界面和 Tauri 2 桌面入口 |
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
