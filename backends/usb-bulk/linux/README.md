# Linux USB Bulk 实验后端

仅用于获准的封闭测试。优先选择已有原生 USB 网卡或标准 Gadget NCM。
保留 Apple NCM。只有确认没有可用直连网络、Device 具备空闲 UDC 时才显式运行此工具。
两端均需 Linekin。工具不改内核、USB role、NetworkManager 配置或默认路由。

## 离线复测

Linux 上需要 GCC、make、pkg-config、libusb-1.0 开发包、Python 3.10+。
在可信构建目录运行。隔离测试另外使用 iproute2、util-linux、ping、dnsmasq、
BusyBox udhcpc、dig、OpenSSL 和 curl。不要关闭 Python 断言。

```sh
make test
sudo python3 nettest.py
# 可选，CLI 二进制使用发起 sudo 的非特权用户执行
sudo env LK_TEST_CLI=/absolute/path/to/linekin python3 nettest.py --full
```

每端独立网络和挂载命名空间。CLI 模式使用私有 /run 和 sysfs，临时身份自动核对六位码。
服务测试使用临时证书、私有 DHCP hook 和本地 DNS，不接触宿主 DNS。
末尾杀掉一端，另一端必须在 5 秒内非正常退出，预期报告 short USB block。
测试使用 SOCK_SEQPACKET 代替 USB，不能推算 USB 性能。

## 接线复测

两端先 make。核实 UDC 的 function 为空、状态为 not attached，管理路径走原有网络。
由测试负责人提供获准的 VID:PID。先启动 Device，在 60 秒内接线并从 Host 的 sysfs
确定拓扑端口（总线号-端口号，可带 hub 层级）。手动指定端口，禁止自动抢占。

```sh
# Device
sudo python3 -I run.py device "$VID_PID" "$UDC"
# Host
sudo python3 -I run.py host "$VID_PID" "$USB_PORT"
```

首次只验证枚举及 256 轮双向随机回显。两端退出后再运行一次验证重开，
随后两端都追加 --tap。TAP 独占创建，通过随机校验才配置 MAC、MTU 和 UP。
运行 linekin usb inspect --json 及 linekin links --json 核实身份，再走常规
scan、pair、connect、start。生产身份必须由人核对六位码。
先停止共享会话并确认回滚，再用 SIGTERM 停止前台 supervisor。
强杀 supervisor 可能留下 ConfigFS、挂载和运行记录，程序遇到同名资源拒绝启动。
人工核对资源归属前不要删除或解绑。

## 协议 v1

单接口 ff/4c/01，名称 Linekin Bulk 1，两个 Bulk 端点。只提供 FS/HS。
每次读写完整 4096 字节块。头部是 LK、版本 1、标志 0、有效总长 u16 LE
（含 8 字节头）和保留零值 u16。随后是连续的 u16 LE 长度及 14–1514 字节
以太帧，无 FCS，块尾补零。USB 控制器按 64 或 512 字节分包。
帧不跨块，发送端在队列有数据时聚合，接收端验证整块后交付。
两条有界套接字队列为独立读写线程提供背压。短块、错误版本、非零填充、
非法长度或断连使会话退出。USB 标识和回显仅检查兼容性，应用身份仍由原有 TLS 配对验证。

## 2026-12-14 验证记录

- A · Ubuntu x86_64 和 RK3588 aarch64 均通过编译、随机回显、截断、长度及描述符测试。
  两个 UDC 均未连接。RK3588 6.1.141-rt 有 ConfigFS、FunctionFS、TUN，无 Gadget NCM。
- B · Ubuntu 隔离双 TAP，MTU 1500，IPv4 与 IPv6 link-local 双向各 100/100。
  双向各 1 GiB 随机 TCP 数据 SHA-256 一致。下表仅为同机模拟，包含生成和哈希时间。
  CPU 为各 bridge 进程的多线程总和，100% 对应一核。两端峰值 RSS 均 1780 KiB。
- C · Ubuntu CLI 在真实系统识别两个 AppleNcm，在隔离环境识别 UsbBulk，完成
  scan、六位码 pair 和可信 connect。Linux 77 项 Rust 测试通过。一次并发复跑出现
  owner_lock_excludes_a_second_owner_and_recovers_after_release 失败，串行复跑通过。
- D · 隔离双向 DHCP、网关、源地址绑定 DNS、接口绑定 HTTPS、撤销默认路由及模拟断端通过。
  审批与取消仅覆盖原有 Rust 测试。没有验证真实 USB 枚举、重开、拔线、实机性能、
  NetworkManager 供网、外网转发、崩溃恢复、GUI 或两机共享会话。

| 方向 | Mbps | 端 1 CPU | 端 2 CPU | SHA-256 |
|---|---:|---:|---:|---|
| 1 → 2 | 3718.9 | 138.5% | 158.5% | 51bd1e299a7e6c940c214612e2886a1e2043f4f235ea6d32b5dc3fac79a1aa21 |
| 2 → 1 | 3509.5 | 127.5% | 112.4% | 42abe3e02a4a19c0657052d424c9ff78edac56da2adc83ae2161a146272443d3 |
