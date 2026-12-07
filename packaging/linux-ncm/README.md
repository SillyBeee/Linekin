# Ubuntu 22.04 安装用户态后端

仅当原生驱动不能提供 Linekin USB 网卡时使用。先停止共享并记录接口、驱动与路由；保留原生包和旧内核。不要 blacklist、unbind 或卸载 cdc_ncm。桌面 App 仍以登录用户运行，后端是独立的前台程序，由 systemd 管理。

在仓库根执行：

```sh
sudo apt install build-essential pkg-config libusb-1.0-0-dev
make -C tools/linux-ncm
getent passwd linekin-ncm || sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin linekin-ncm
sudo install -D -o root -g root -m 0755 tools/linux-ncm/linekin-ncm /usr/local/libexec/linekin-ncm
sudo install -m 0644 packaging/linux-ncm/70-linekin-ncm.rules /etc/udev/rules.d/
sudo install -m 0644 packaging/linux-ncm/linekin-ncm.service /etc/systemd/system/
sudo udevadm control --reload-rules
sudo systemctl daemon-reload
sudo systemctl enable --now linekin-ncm.service
```

重新插入目标 USB 设备以应用规则。专用系统账户不能登录；不要把桌面用户加入其组。服务需要 `/dev/net/tun`、目标 USB 节点读写权限和主机网络命名空间中的 `CAP_NET_ADMIN`；该能力不限于单张 TAP，因此不要赋予 GUI 或在用户可写位置安装服务程序。无须给可执行文件设置 setuid 或文件 capability。udev 按 VID/PID 授权，不提供对端身份验证；仍需完成 Linekin 配对。

`systemctl status linekin-ncm` 与 `journalctl -u linekin-ncm -b` 检查后端；`ip -d link`、`ip -6 addr` 检查接口和链路本地地址。服务运行不等于已配对。已绑定原生驱动时，不要为强制出现 TAP 而手动拆驱动。

### 能配对，但不能共享 IPv4？

Ubuntu 22.04 上，`nmcli device status` 可能把 TAP 显示为 `tun  unmanaged`，即使 `ip -6 addr` 已显示它的链路本地地址。**仅直连、发现和配对不需要 NetworkManager 接管**。不要为修复这个提示而启用全局网卡管理，也不要在正在配对或共享时切换 profile。

共享依赖 NetworkManager。真机上，针对一张选定 TAP 激活临时 `type tun`、`tun.mode tap`、`tun.pi no` 的 profile 后，IPv6 仍能互通。对于其原地址按 MAC EUI-64 生成的 TAP，需保留 `ipv6.addr-gen-mode eui64`，避免额外地址干扰接口选择。profile 激活和 ping 成功不能代替 DHCP、DNS、HTTPS 以及取消后的恢复验证，参见[双机验收记录](../../docs/linux-ncm-acceptance.md)。

回退：先在 App 停止共享并确认恢复，再 `sudo systemctl disable --now linekin-ncm.service`。为撤销 USB 授权，移除上面安装的专用 udev 规则、重新加载 udev 规则并重新插线；如需卸载，移除上述专用服务文件和二进制，再 `sudo systemctl daemon-reload`。不修改或清空其他连接、路由、NetworkManager 配置或系统驱动。
