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

计划提供三种模式：仅直连、由本机供网、由对端供网。仅直连时不通过该链路设置默认网关。

## 当前进度

项目处于原型阶段。桌面界面已接入本机主机名、系统平台、架构和应用版本，对端发现与配对待接入，macOS 已完成本地构建与启动检查。GitHub Actions 已配置 macOS、Windows 和 Ubuntu 的构建检查。

- [x] 建立桌面工程与 Rust 工作区
- [ ] 验证真机直连并接入设备配对
- [ ] 实现双向供网切换与失败回滚
- [ ] 验证跨平台互通并发布安装包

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

## 仓库结构

| 目录 | 职责 |
| --- | --- |
| [`apps/desktop`](apps/desktop) | React / TypeScript 界面和 Tauri 2 桌面入口 |
| [`crates/link-core`](crates/link-core) | 预留设备配对、连接协议和切换状态逻辑 |
| [`crates/platform-net`](crates/platform-net) | 预留各系统的网卡配置与网络共享适配 |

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
