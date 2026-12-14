# Ubuntu 22.04 安装用户态后端

### GNOME 图标与系统托盘

Deb 包安装 `linekin-desktop` 的 256×256 图标到 `hicolor`，与启动器图标名称匹配，以便 GNOME dock 显示 Linekin logo。托盘支持 Linux 关闭窗口隐藏：设置中默认开启「关闭窗口时隐藏到后台」，设置保存在用户配置目录的 `preferences.json`。右键菜单提供显示窗口、隐藏窗口、打开连接页面和退出应用；点击托盘图标仅显示窗口。退出菜单继续经过现有网络恢复流程，关闭窗口隐藏不会终止配对或共享。

安装并启动服务后，下一次物理插入 Apple `05ac:1905` 时，Linux 默认使用 Linekin 用户态 CDC-NCM。安装前已经工作的原生网卡可继续使用。服务仅在 udev 正在处理目标设备首次 add、且两组原生网卡尚未发布或激活时交接。设备同时匹配多台、交接窗口已过、服务停用时保留内核选择。桌面以登录用户运行。

在仓库根执行：

```sh
sudo apt install build-essential pkg-config libusb-1.0-0-dev
make -C backends/apple-ncm/linux
getent passwd linekin-ncm || sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin linekin-ncm
sudo install -D -o root -g root -m 0755 backends/apple-ncm/linux/linekin-ncm /usr/libexec/linekin-ncm
sudo install -m 0644 packaging/linux-ncm/70-linekin-ncm.rules /etc/udev/rules.d/
sudo install -m 0644 packaging/linux-ncm/linekin-ncm.service /etc/systemd/system/
sudo udevadm control --reload-rules
sudo systemctl daemon-reload
sudo systemctl enable --now linekin-ncm.service
```

重新插入目标 USB 设备以应用规则。专用系统账户不能登录；不要把桌面用户加入其组。服务需要 `/dev/net/tun`、目标 USB 节点读写权限和主机网络命名空间中的 `CAP_NET_ADMIN`；该能力不限于单张 TAP，因此不要赋予 GUI 或在用户可写位置安装服务程序。无须给可执行文件设置 setuid 或文件 capability。udev 按 VID/PID 授权，不提供对端身份验证；仍需完成 Linekin 配对。

`systemctl status linekin-ncm` 与 `journalctl -u linekin-ncm -b` 检查后端；`ip -d link`、`ip -6 addr` 检查接口和链路本地地址。服务运行不等于已配对。已绑定原生驱动时，不要为强制出现 TAP 而手动拆驱动。

### 仅直连 IPv4 与共享

在 Ubuntu 登录的 GNOME 桌面中打开 Linekin。如果 `lk-ncm0` 和 `lk-ncm2` 同时可用，在「连接与接口」中选择通向对端的接口。只有一个可用 TAP 时，桌面自动选中。保留两端的 IPv6 链路本地地址以供发现和配对。

对尚无活动连接配置和 IPv4 地址的选定 TAP，App 会请求 NetworkManager 管理此接口，创建只驻留内存的 `type tun`、`tun.mode tap`、`tun.pi no` 配置。NetworkManager 用 `ipv4.method link-local` 选择 `169.254.x.x/16` 并进行地址冲突检测。配置仅添加直连路由，IPv4 使用 `never-default`，IPv6 使用 `ignore` 继承内核已有地址，DNS 沿用现有网络。登录用户需要 NetworkManager 的 `network-control` 和 `settings.modify.system` 权限，可用 `nmcli general permissions` 检查。应用的诊断页显示配置错误。

检查 `ip -4 addr show dev lk-ncm0`、`ip -6 addr show dev lk-ncm0` 和 `ip -4 route show default`，将接口名换成实际选择。现有活动连接或管理员配置的 IPv4 优先。供网使用独立的临时 profile，结束后按 UUID 恢复直连基线。切换所选 TAP 或正常退出时，App 删除自己的基线 profile，按原状态恢复 NM 托管。接口重新创建时按新的 ifindex 处理。Jammy 在删除活动连接时会清空接口地址，所以 App 先用相同 UUID 恢复成仅原 EUI-64 链路本地地址的配置，交还 TAP 后再删除临时 UUID。真机交还后，该 TAP 的内核 `addr_gen_mode` 为 `1`，原 IPv6 地址保留且可通信，IPv4LL 地址及其路由随配置清理。

回退时，先在 App 停止共享并确认网络恢复，再运行 `sudo systemctl disable --now linekin-ncm.service`。正常停止会先释放 TAP 和 USB，再对本次接管的原生控制接口请求内核重探测。用 `lsusb -t`、`ip -br link` 确认原生驱动和接口。如果内核本身缺少适配驱动，它会恢复到插入前的无网卡状态。服务被强杀或机器断电时，禁用服务后重新插线可重新触发内核匹配。卸载手动安装的版本时，移除专用 udev 规则、单元和二进制，执行 `sudo udevadm control --reload-rules` 与 `sudo systemctl daemon-reload`，重新插线撤销设备节点授权。
