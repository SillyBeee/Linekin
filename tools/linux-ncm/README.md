# Linux CDC-NCM fallback

`linekin-ncm` 是独立的前台进程，面向 Apple `05ac:1905` 双 CDC-NCM 功能。它从活动配置的 Union 描述符查找每个控制接口的数据接口，再从备用设置读取 bulk IN/OUT。控制接口 0、2 分别对应 `lk-ncm0`、`lk-ncm2`，各自使用 Ethernet 功能描述符给出的 MAC，两张 TAP 的 ifalias 都是 `linekin:cdc-ncm:05ac:1905`。控制接口可以没有 interrupt 端点。

## 构建和测试

在 Debian/Ubuntu 安装 `build-essential`、`pkg-config` 和 `libusb-1.0-0-dev`。从本目录运行：

```sh
make
make test
```

`make` 生成 `./linekin-ncm`。`make test` 仅依赖 C 编译器，Linux 和 macOS 都可运行。测试模拟 Union、控制请求与短传输失败、4/8 字节输入大小、NTB16 对齐、链式 NDP、重叠和越界块。它不打开 USB 或 TAP。

## 运行与退出

按 [Linux 部署说明](../../packaging/linux-ncm/README.md) 配置服务用户、udev 设备权限和 systemd。服务需要读写目标 USB 设备和 `/dev/net/tun`，使用 `CAP_NET_ADMIN` 建立 TAP；运行目录 `/run/linekin-ncm` 由服务用户独占。启动后先取得 `helper.lock` 排他锁，再每秒枚举一次设备。设备连续两次出现才开始探测。任一目标控制或数据接口已有内核驱动时整机让给原生驱动。如果初次枚举出现多台匹配设备，等待目标唯一。接口竞争由 libusb claim 和 `IFF_TUN_EXCL` 最终裁决。

helper 对每个功能协商 NTB16、无 CRC 和输入块大小，根据设备能力设置最大以太网帧 1514 字节和包过滤器。发送时每块包含一帧，接收支持同块多帧及链式 NDP。USB 块上限为 32 KiB，TAP 使用标准 1500 MTU。非阻塞 TAP 在队列拥塞时允许丢包。进程只设置 TAP 的 MAC、ifalias 和 UP 标志，IP、路由和 DNS 交给系统及上层应用管理。

拔线、传输错误或退出都会取消异步传输、关闭非持久 TAP 并释放已 claim 的接口。拔线后进程继续枚举，可在下一次连接时重建两个 TAP。运行日志由 stderr 输出，可通过 `journalctl -u linekin-ncm` 查看。
