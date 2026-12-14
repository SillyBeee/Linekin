# Windows Apple NCM 驱动适配

此目录保存 Apple USB 设备 `05ac:1905` 的候选驱动补丁。上游是 MIT 许可的 [apple-usb-ncm](https://github.com/by1907047/apple-usb-ncm)，基准提交为 `4174afb7103f236d7ffaa069f59f4568c32e074e`。补丁仅匹配复合设备父节点，按上游逻辑使用第一组 NCM 控制和数据接口。

在基准提交的工作树根目录应用补丁后，更新源码清单并运行可移植验证：

```sh
git apply /path/to/linekin/backends/apple-ncm/windows/apple-1905.patch
python3 tools/update_source_current.py
python3 tools/run_portable_tests.py
```

原生构建使用 EWDK 10.0.26100 x64，见上游的 [构建说明](https://github.com/by1907047/apple-usb-ncm/blob/4174afb7103f236d7ffaa069f59f4568c32e074e/docs/BUILDING.md)。生成的驱动仍需 INF、签名和实机验证。验收时应确认网卡启动、两端 IPv6 链路本地互通、CLI 和桌面配对、双向传输以及拔插重连。
