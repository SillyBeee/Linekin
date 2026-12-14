# Linekin 后端地图

想知道某台机器会识别出什么接口，先看 [Manager](../crates/usb-transport/src/manager.rs) 的注册表。
想排查设备枚举或数据传输，按下表找实现。系统已提供的能力直接复用，只有项目自带的驱动、补丁和进程放在本目录。

| 后端 | Rust 探测与生命周期 | 数据通道与所有权 |
| --- | --- | --- |
| Native | [Linux](../crates/usb-transport/src/backends/native/linux.rs) · [macOS](../crates/usb-transport/src/backends/native/macos.rs) · [Windows](../crates/usb-transport/src/backends/native/windows.rs) | 操作系统网卡。Linux 只接受驱动匹配 cdc_ncm 的设备。Windows 使用系统适配器 GUID 校验共享目标。 |
| AppleNcm | [apple_ncm.rs](../crates/usb-transport/src/backends/apple_ncm.rs) | [Linux 用户态守护进程](apple-ncm/linux/) 独立维护 lk-ncm0 和 lk-ncm2。Windows 的[驱动补丁](apple-ncm/windows/)生成系统网卡，运行时归 Native。 |
| NcmGadget | [ncm_gadget.rs](../crates/usb-transport/src/backends/ncm_gadget.rs) | 识别外部服务创建的接口，检查受信记录、接口索引和 MAC。当前仓库不创建标准 Gadget。 |
| UsbBulk | [usb_bulk.rs](../crates/usb-transport/src/backends/usb_bulk.rs) | [Linux 实验实现](usb-bulk/linux/) 使用[Host libusb](usb-bulk/linux/host.c)、[Device FunctionFS](usb-bulk/linux/linekin_ffs.py)、[公共帧格式](usb-bulk/linux/frame.h)和 [TAP 桥](usb-bulk/linux/bridge.c)。必须显式启动。 |

## 从设备到共享

1. [UsbBackend](../crates/usb-transport/src/backend.rs) 的 probe 只读。Manager 按 Native、AppleNcm、NcmGadget、UsbBulk 顺序合并同名接口。不同接口仍分别返回。桌面保留当前可用连接，多条等价链路需要用户选择。
2. [共享接口清单](../crates/linekin-core/src/device.rs) 同时供 CLI 和桌面使用。运行 `linekin usb inspect --json` 查看角色、物理端口、接口索引和 UDC，运行 `linekin links --json` 查看激活状态和地址。无法确认角色时返回 Unknown，无法确认拓扑时 physicalPort 为空。
3. [DirectLink](../crates/linekin-core/src/direct_link.rs) 通过 Start::Existing 绑定已有接口。Session::status 重新核对设备，索引改变后原会话失效。停止只释放引用。Linux 临时网络配置先回滚，失败则保留句柄重试。只有 Start::Bulk 创建专属子进程，要求可信的绝对路径、明确角色、测试 VID:PID 和端口。列举设备不触发提权或驱动安装。
4. [link-core](../crates/link-core/src/) 实现发现、配对、TLS 和共享协议。[linekin-core](../crates/linekin-core/src/sharing_session.rs) 协调审批、取消和恢复。USB 的 Host 和 Device 都可以供网或受网。
5. [platform-net](../crates/platform-net/src/lib.rs) 定义 NetworkOps。[Linux](../crates/platform-net/src/linux/) 管理 NetworkManager 和 TAP 基线，[macOS](../crates/platform-net/src/macos/) 管理接收端及授权助手，[Windows](../crates/platform-net/src/windows/) 管理 ICS 与 DHCP。macOS 的授权入口仍由桌面应用提供。

## 扩展与复测

增加后端时先在 [types.rs](../crates/usb-transport/src/types.rs) 声明类型，在 backends 模块实现 UsbBackend，再加入 Manager，补充[桌面标签](../apps/desktop/src/usbLink.ts)和设备替换测试。新增 TAP 必须提供可验证的身份，不能仅凭接口名修改网络。

```sh
cargo test --workspace --locked
node --test apps/desktop/tests/usbLink.test.mjs
# Linux
make -C backends/apple-ncm/linux test
make -C backends/usb-bulk/linux test
```

隔离双 TAP 的测试步骤和实线验收缺口见 [Bulk 验证说明](usb-bulk/linux/README.md)。打包和手动部署见 [Linux NCM 部署说明](../packaging/linux-ncm/README.md)。
