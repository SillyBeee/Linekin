# Linux 用户态 CDC-NCM：双机验收单

## 当前证据

2026-12-07，在 Apple Silicon 开发机用指定登录工具连接 `192.168.31.226:22`，SSH 返回 `Operation timed out`（255），未登录，未改动目标机的驱动、接口或网络。超时本身不能判断 USB 是否已接好。过去约 330 Mb/s 的短时单向数据属于原生驱动，不能作为本后端的结果。

用户切回网络后，SSH 登录成功。真机内核 `6.8.0-149-generic`，已有 `cc`、libusb `1.0.25`；`05ac:1905` 当前以 480M 枚举。普通用户 `lsusb -v` 提示不能完整打开设备，但已输出活动描述符：Union 0→1（alt 1：bulk `81/01`）、2→3（alt 1：bulk `82/02`）；两个控制接口均零端点。`lsusb -t` 显示四个接口均已绑定 `cdc_ncm`，存在两张原生网卡，Wi-Fi 持有默认路由。未解绑、未卸载。以上是原生优先场景的基线，不是用户态通信的通过记录。

同日，普通用户在目标机独立临时目录运行 `make && make test`：使用系统 libusb 成功链接 Linux helper；协议测试通过 Union 映射、控制协商与错误注入、NTB16 对齐、链式 RX 和畸形块处理。首次编译有一处 TAP flags 到 `short` 的转换警告；修正后在新的真机临时目录使用 `-Wall -Wextra -Wpedantic -Werror` 重新构建 helper 成功，协议测试再次通过。此测试未启动服务或占用 USB。

最终集成回归（开发机 macOS ARM64）：`cargo test --workspace --locked --offline` 85 项通过（桌面 48、link-core 28、platform-net 9）；Node 接口选择测试 2/2，通过 `tsc --noEmit` 和 Vite 生产构建。宿主签名版 Node 加载 Rollup 原生模块时出现 Team ID 不匹配；改用工程缓存的独立 Node 24.21.0 成功，不需修改签名或系统保护。未将前端生产构建当作 Linux GUI 安装包验收。

## 真机验证顺序

1. 保留独立管理连接。在 Ubuntu 记录 `uname -r`、`lsusb -d 05ac:1905 -v`、`lsusb -t`、`ip -br link`、`ip -6 addr`、`ip -4 route show table all`、`ip -6 route show table all`、`resolvectl status`、`nmcli connection show --active`。Mac 同时保存 `ifconfig`、`netstat -rn`、`scutil --dns`。记录已加载模块及已安装回退包；不要卸载活动驱动。优先在原版旧内核的干净启动环境测试。
2. 核对活动配置和各控制接口的 CDC Union master/slave，记录数据接口备用设置和 bulk IN/OUT 端点。不要从接口编号猜测 slave，也不要将缺少 interrupt IN 判为不能用。已有原生链路时，启动后端不应改变其 ifindex、地址或活动配对。
3. 无原生接口时，以普通用户启动桌面，不以 root 运行 GUI。记录 TAP、ifindex、MAC、IPv6 link-local 和对端的真实接口；两端分别执行 `ping6 -c 3 'fe80::<对端地址>%<本端接口>'`（用实际值替换），同时在所选接口抓取 ICMPv6，排除 Wi-Fi 绕行。单向成功不足以通过。
4. 在 GUI 首次配对，比对两端验证码，拒绝一次并确认不记住，再同意。保留配对结果，拔线等待会话结束，重新插入，验证重新发现和已记住的身份；旧接口索引和旧审批不能沿用。
5. 两个供网方向分别测试：记录临时 IPv4、网关、DNS；绑定 USB 接口做 HTTPS 和 DNS 抓包。分别执行正常停止、拔线、后端退出；等待恢复机制完成后与第 1 步比较。重插后再次配对和通信。不手工清理路由、PF 或 NetworkManager profile 来制造通过结果。
6. 停用用户态服务后重新测原生回退；若进行吞吐测量，注明方向、时长、MTU、CPU 和丢包，正反方向分列。

经用户授权临时解绑后，真机四个目标 USB 接口归 usbfs，Wi-Fi 管理连接保持；Mac `en4` → Linux `lk-ncm0` IPv6 ping 3/3，平均 0.853 ms，反向 3/3，平均 0.750 ms。此项验证的是用户态真实收发，不代表吞吐测试。Jammy 默认将两个 TAP 报为 `tun:unmanaged`，不能由此推断 NetworkManager 已能共享 IPv4。随后用独立测试身份完成用户态真实发现、两端首次同码确认及双端 `PAIRED`。向受限 helper 发送 SIGTERM 后 TAP 消失，重启后 ifindex 由 8 变为 10；IPv6 重复地址检测完成后出现 `TRUSTED_AUTO`，两端再次 `PAIRED`。Mac 使用当前 link-core，Linux 使用既有 headless-pair 工具；本项不是最新桌面 GUI 端到端验收。SIGTERM 验证的是后端停止和 TAP 重建，并非人工拔插物理线。原生回滚已验证：目标设备四个 USB 接口全部重新绑定 `cdc_ncm`，按原 UUID 恢复 Ubuntu USB profile 后，原 IPv4 `169.254.203.215/16` 和 IPv6 地址恢复。Ubuntu → Mac 原生 IPv6 ping 3/3，反向 2/2；Wi-Fi 默认网关及 DNS 均为 `192.168.31.1`，Mac 转发状态为 0，两端原桌面应用已恢复。已撤销目标 USB 临时 ACL、删除测试专用账户、服务程序和临时 NM profile，并停止兜底回滚计时器。

IPv4 局部验收：在选定 `lk-ncm0` 激活临时 NM `tun` profile 并配置 `10.246.95.2/30` 成功，保留 EUI-64 IPv6 后 USB ping 3/3。这不是端到端 IPv4 或互联网共享验收。物理拔插、最新桌面双端 GUI、共享方向上的 DHCP/DNS/HTTPS 及共享断链自动恢复、用户态吞吐尚未实测。
