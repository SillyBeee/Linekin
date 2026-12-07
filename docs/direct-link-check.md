# 直连链路检查

在两端分别运行以下命令。先记录未接线时的输出，再用支持主机间组网的 Thunderbolt / USB4 线连接两台电脑并重新运行。

```sh
sh scripts/link-diagnostics.sh
```

- macOS：对比 Thunderbolt / USB4 拓扑、硬件端口和接口状态，检查 Thunderbolt Bridge 是否出现或变为活动状态。
- Linux：对比 Thunderbolt 设备、接口地址和 NetworkManager 状态。脚本需要 `ip`，并在存在 `nmcli` 时显示 NetworkManager 信息。
- 两端均获得直连接口地址后，通过该接口验证对端可达，再记录系统版本、端口、线材和接口名称。仅检测到 Thunderbolt 设备不足以确认网络互通。

## Mac 到 Ubuntu 的 USB CDC-NCM 直连

Apple Silicon Mac 通过普通 C-to-C 线接入 Ubuntu 时，可能枚举为 `05ac:1905`。Ubuntu 需要支持该设备的 `cdc_ncm` 驱动。直连配置使用 IPv4 和 IPv6 链路本地地址，禁止设置默认路由，并启用自动连接。只选择已与 macOS 网络接口验证互通的一张 USB 网卡。

验收时查询 Ubuntu 的 NetworkManager 状态，确认 USB 接口显示已连接。Mac 上用 `ssh -B <Mac USB 接口>` 或 `scp -o BindInterface=<Mac USB 接口>` 访问 Ubuntu 的 USB 地址，并以 `SSH_CONNECTION` 中的源地址核对路径。拔插同一端口后再次验收，避免默认路由选到 Wi-Fi。来回传输同一个文件并校验内容，确认链路可以持续传输。

## 在 Linekin 中配对

两端选择 CDC-NCM 接口后，通过 USB 链路本地 IPv6 自动发现对方。首次连接时，核对两端显示的六位数字并分别确认。确认后，两端保存对端证书指纹。以后重新启动时，Linekin 使用原身份完成握手。

2026-12-04 在 Mac `en3` 和 Ubuntu `enxa6673e2545b3` 上运行无界面测试。使用独立身份目录与固定测试端口（UDP `43953`、TCP `42983`）。一端拒绝时两端均未保存信任。两端接受并退出后，在原端口连续立即重启四次，四次均发现对端并使用已保存的身份完成握手。

## 供网验收

接收端的 DHCP 租约可能安装默认网关和 DNS。在已有网络连接的机器上，验收前后检查默认路由、DNS 及域名解析。测试互联网访问时，将流量绑定到 USB 接口，并用单个目标地址的路由验证转发。测试结束后恢复仅直连，确认默认路由、DNS 和 USB 直连均已恢复。

本机实测中，Ubuntu 的共享 DHCP 向 Mac 下发了网关和 DNS，随后出现域名解析超时。Mac 供网使用系统互联网共享，Ubuntu 在独立网络命名空间中通过 USB 完成 HTTPS 请求，主系统默认路由保持原样。关闭共享后，Mac 的 Wi-Fi 默认路由、DNS 和 USB IPv6 通信已恢复，`en3` 起初只有 IPv6，拔插并等待 IPv4 链路本地地址重新绑定后，绑定 `en3` 的 IPv4 TCP 测试也恢复。

Mac → Ubuntu 的 DHCP 抓包已确认 Discover、Offer、Request、ACK 完整交换。Ubuntu 收到 `192.168.2.2/24`，网关和 DNS 均为 `192.168.2.1`，租期 3600 秒。测试在独立网络命名空间内应用抓包确认的租约地址，绑定 USB 接口请求公网 HTTPS 返回 `301`。测试后恢复 Ubuntu 仅直连配置，默认路由和 DNS 文件与测试前一致。

Ubuntu → Mac 隔离复测使用 `en3` 的临时静态地址 `10.42.0.250/24`。直接查询 Ubuntu 共享网关 `10.42.0.1` 的 DNS 返回 `NOERROR`，经 USB 到公网测试地址的 HTTPS 返回 `301`。测试期间 Mac 默认路由和系统 DNS 保持在 Wi-Fi。测试后恢复 Ubuntu 仅直连及 Mac 的 DHCP 配置。

Ubuntu → Mac 的 DHCP 实测中，在 Ubuntu 启动共享后刷新 `en3`，Mac 获得 `10.42.0.200`，网关和 DNS 均为 `10.42.0.1`。Wi-Fi 仍是默认出口，USB 网关的 DNS 作为 `en3` 的接口专属解析器出现。普通 HTTPS 请求和绑定 `en3` 的 HTTPS 请求均返回 `200`。Ubuntu 退出共享而 USB 保持连接时，Mac 保留旧租约和 DNS。对 `en3` 执行 `ipconfig set en3 NONE` 再执行 `ipconfig set en3 DHCP` 后，旧 DNS 消失，Wi-Fi 公网 HTTPS 返回 `200`。

脚本只读取本机状态。输出可能包含 IP、MAC 地址和设备标识，提交公开报告前请遮盖这些字段。

## 核对 USB IPv4 与供网权限

macOS 用 `ifconfig <USB接口>` 查看地址和掩码，Ubuntu 用 `ip -4 addr show dev <USB接口>` 查看地址和前缀长度。如果两端都是 `169.254.x.x/16`，即使第三段不同也在同一子网。用以下命令绑定接口，分别验证两个方向。

```sh
# macOS
ping -b <USB接口> -c 3 <Ubuntu的USB地址>
# Ubuntu
ping -I <USB接口> -c 3 <Mac的USB地址>
```

验证供网时，在接收端检查默认路由是否经过 USB，随后测试 DNS 和 HTTPS。取消共享后再次检查路由是否恢复。

如果 Ubuntu 报 `Failed to add ... connection: Insufficient privileges`，请从已登录的 Ubuntu 桌面重新打开 Linekin。在该桌面的终端运行 `nmcli general permissions`，检查 `network-control` 和 `settings.modify.system` 两项。SSH 启动的进程即使能打开图形窗口，也可能使用不同的会话授权。
