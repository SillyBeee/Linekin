# USB 角色实机检查

在 Linux / macOS 运行 `./probe.sh`，Windows 运行 `.\probe.ps1`。两者只读，分别在未插线、插线后、拔线后保留输出。另运行 `linekin links --json` 检查应用实际识别的接口。没有条目表示本次未观察到，不能据此断言硬件永远不支持。

## 2026-12-14 基线

- Steam Deck LCD Jupiter，F7A0131，SteamOS 6.11.11-valve27 内核。04:00.3、04:00.4 为 1022:162c、1022:163b，均绑定 xhci_hcd。模组别名解析只有 xhci_pci，dwc3_pci 的 AMD 匹配项是 163a 和 7912。USB Role Switch 和 NCM 编进内核配置不代表控制器已开放。A-to-C 插入后 ACAD=1、Charging，extcon 的 USB 和 USB-HOST 均为 0，无 UDC、typec、usb_role 条目。没有改 BIOS 或重绑 PCI。另一个项目在 [Deck OLED](https://github.com/Flexlug/decky-controller/blob/main/docs/HARDWARE.md) 上报告 DRD 后设备 ID 变化，应在本机复验。
- Windows 11 26200，ASUS FA507NU。5 个 USBXHCI，UCSI 与 USB4 路由已运行。URS、UFX、GenericUSBFn 已注册但停止，未观察到关联的活动设备。参考 [URS 硬件要求](https://learn.microsoft.com/en-us/windows-hardware/drivers/usbcon/dual-role-controller-bringup-for-a-usb-type-c-system)。A-to-C 的 A 端固定为主机，不能用这次测试判定其 C 端口的数据角色。
- Mac16,12，macOS 27.2.1。AppleUSBDeviceNCM11Data 下 en3、en4、anpi0、anpi1 均 inactive。只观测到系统预建接口，未验证可主动切换。
- Windows 和 Deck 本次 A-to-C 接线后 Linekin 接口列表均为空。充电无法证明 SuperSpeed 线对有效。

## Linux 后端选择

首先查 [Type-C data_role](https://github.com/torvalds/linux/blob/master/Documentation/ABI/testing/sysfs-class-typec)，非 Type-C 查 [usb_role](https://github.com/torvalds/linux/blob/master/Documentation/ABI/testing/sysfs-class-usb_role)。无可写接口仍可能由固件自动选择角色。独立检查 UDC 及当前占用，再决定能否创建 NCM。不要把 power_role、extcon 或 DbC 状态解释成 UDC。

## 可选 DbC 实验

本次实验在 Jupiter 直连可信 Windows 时，以管理员权限临时打开 04:00.3 的 DbC，90 秒后关闭。Windows 观察 USB VID 1d6b PID 0010，Deck 观察 configured 和 ttyDBC。该功能只提供专用串行通道，需另行验证主机驱动和数据传输。[内核文档](https://docs.kernel.org/6.8/driver-api/usb/usb3-debug-port.html) 的基线是专用调试线，普通 A-to-C 是待测组合。

本次 04:00.3 实测 90 秒，控制器由 disabled 进入 enabled，期间 ACAD 从 1 变 0 再变 1，未观察到 connected 或 configured、ttyDBC 或 Windows 1d6b:0010。结束后两次确认 disabled，两端 links 仍为空。参见 [Linux 6.11 DbC 状态机](https://github.com/torvalds/linux/blob/v6.11/drivers/usb/host/xhci-dbgcap.c)。未验证线材 SuperSpeed 能力及 DbC 实际路由，不将结果推广到所有端口或机型。

### BIOS 更新对照

Jupiter 上一次保存 DRD 后，F7A0131 的启动日志确实显示 04:00.3 变成 1022:163a，PCI class 由 0x0c0330 改为 0x0c03fe。随后 jupiter-biosupdate 自动更新到 F7A0133，新一轮启动又枚举为 1022:162c。若设置后仍缺少 UDC，先核对当前和上一次启动日志的 BIOS 版本与 PCI ID，再判断是否需要重新保存设置。

### F7A0133 再次开启 DRD 后的实测（2026-12-14）

- Steam Deck LCD，7.2.7-valve2-2-neptune-72。04:00.3 为 1022:163a，UDC 为 dwc3.1.auto。临时加载系统 g_ncm，按实际接口写入 /run/linekin-gadget/link，使用临时 NetworkManager 配置。测试没有使用自定义 VID/PID 的 ConfigFS 路径。udev 默认设置 NM_UNMANAGED=1，需要对新建的 usb0 执行 nmcli device set usb0 managed yes。
- A-to-C 直连，UDC configured / high-speed，Windows 11 26200 自动加载 UsbNcm，报告 426 Mbps（非吞吐实测）。即使链路已连通，extcon 仍报告 USB=0、USB-HOST=0，不能用它阻止连接。双向 IPv6 各 2 包无丢失。两端 CLI 首次安全码一致，进入认证 Direct 会话。
- Windows ICS 供网，Deck 获得 192.168.137.70，网关 192.168.137.1。绑定 usb0 访问 HTTPS 返回 200。Wi-Fi 保持连接且默认路由优先，未验证全机自动切换出口。取消一度提示 Windows is restoring the network，随后两端回到 Direct。
- 反向第一次因系统缺少 dnsmasq 失败，恢复 Direct。临时使用 SteamOS extra-3.9 的 dnsmasq 2.93-1（按本地包数据库核对 SHA-256），Windows 获得 10.42.0.117，默认出口为 USB，向 10.42.0.1 查询 DNS 成功，绑定 USB 地址访问 HTTPS 返回 200。Deck 状态中保留上次错误文本，但实际模式为 LocalShares。取消后 Windows 恢复原路由，ICS 共享数为零，Deck IPv4 转发恢复 0，临时挂载及测试用 root 身份已删除。
- 这是 CLI 的临时实机实验。正式部署仍需处理 SteamOS 的 dnsmasq 依赖、权限和启动流程。未验证桌面 GUI、拔线自动恢复或 USB 3 吞吐量。
- 关闭共享会话后，用原测试身份执行 connect。两端同时启动时 25 秒认证窗口超时，Windows 先启动、Deck 延迟 25 秒后，两端均认证成功并退出 0，未重新配对。此项不涉及物理拔线。
