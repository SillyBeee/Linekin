# Linux 用户态 CDC-NCM

`linekin-ncm` 是独立的前台进程，面向 Apple `05ac:1905` 双 CDC-NCM 功能。它从活动配置的 Union 描述符查找每个控制接口的数据接口，再从备用设置读取 bulk IN/OUT。控制接口 0、2 分别对应 `lk-ncm0`、`lk-ncm2`，各自使用 Ethernet 功能描述符给出的 MAC，两张 TAP 的 ifalias 都是 `linekin:cdc-ncm:05ac:1905`。控制接口可以没有 interrupt 端点。

## 构建和测试

在 Debian/Ubuntu 安装 `build-essential`、`pkg-config` 和 `libusb-1.0-0-dev`。从本目录运行：

```sh
make
make test
```

`make` 生成 `./linekin-ncm`。`make test` 仅依赖 C 编译器，Linux 和 macOS 都可运行。测试模拟 Union、控制请求与短传输失败、4/8 字节输入大小、NTB16 对齐、链式 NDP、重叠和越界块。它不打开 USB 或 TAP。

## 运行与退出

服务锁定 `/run/linekin-ncm/helper.lock` 后监听专用 Unix socket。物理插入 `05ac:1905` 时，udev 的 `--arrival` 分支通知服务，并最多等待两秒让服务完成接口交接。服务验证通知方 UID、截止时间、USB 拓扑、VID/PID 和两个 CDC Union。如果网卡已由 udev 发布、已 UP、驱动不是 `cdc_ncm` 或出现多台候选设备，服务保留原生链路。通过检查时，usbfs 在同一设备句柄上按驱动名执行 `USBDEVFS_DISCONNECT_CLAIM`。随后以 libusb 和两个排他 TAP 建立连接。内核没有适配驱动时，普通枚举也可启动用户态链路。安装时已插入或已经发布的原生网卡会继续工作，下次物理插入再应用默认策略。

正常退出和建立失败时，服务先关闭 TAP、释放两个功能，再请求重探测本次接管的原生控制接口。物理移除后，内核会在下次枚举时重新匹配驱动。Linux `make test` 还会验证已发布和已 UP 的网卡、合成 add、过期请求及断开通知方等分支。

每个 CDC-NCM function 有独立的 TAP 和 USB transfer 生命周期。单个 function 的 setup 或 transfer 失败只释放该 function 并记录退出原因，另一个 function 继续运行；只有两端功能都不可用或设备整体移除时，session 才结束并重新枚举。

helper 对每个功能协商 NTB16、无 CRC 和输入块大小，根据设备能力设置最大以太网帧 1514 字节和包过滤器。发送时每块包含一帧，接收支持同块多帧及链式 NDP。USB 块上限为 32 KiB，TAP 使用标准 1500 MTU。非阻塞 TAP 在队列拥塞时允许丢包。进程只设置 TAP 的 MAC、ifalias 和 UP 标志，IP、路由和 DNS 交给系统及上层应用管理。

拔线、传输错误或退出都会取消相关异步传输、关闭该 function 的非持久 TAP 并释放已 claim 的接口。拔线后进程继续枚举，可在下一次连接时重建两个 TAP。日志会记录 transfer status、TAP errno 和 session 错误，可通过 `journalctl -u linekin-ncm` 查看。
