# 直连链路检查

在两端分别运行以下命令。先记录未接线时的输出，再用支持主机间组网的 Thunderbolt / USB4 线连接两台电脑并重新运行。

```sh
sh scripts/link-diagnostics.sh
```

- macOS：对比 Thunderbolt / USB4 拓扑、硬件端口和接口状态，检查 Thunderbolt Bridge 是否出现或变为活动状态。
- Linux：对比 Thunderbolt 设备、接口地址和 NetworkManager 状态。脚本需要 `ip`，并在存在 `nmcli` 时显示 NetworkManager 信息。
- 两端均获得直连接口地址后，通过该接口验证对端可达，再记录系统版本、端口、线材和接口名称。仅检测到 Thunderbolt 设备不足以确认网络互通。

脚本只读取本机状态。输出可能包含 IP、MAC 地址和设备标识，提交公开报告前请遮盖这些字段。
