# 双机连接故障交接 · 2026-12-09 · Linekin / lead

## 17:55 双机复核 · Linekin / lead

Ubuntu 内核记录 17:34:01 设备 016 断开，17:34:05 同一端口重新枚举为 017。原生 cdc_ncm 再次绑定失败，同一 helper 进程重新建立两张 TAP。Mac en3 与 Ubuntu lk-ncm0 的 IPv4 双向各 35/35、IPv6 双向各 5/5。Ubuntu 应用记录可信设备发现、pairing_authenticated 成功、sharing_connected 成功（第 130 次尝试），复核时 USB IPv6 TCP 42792 仍 ESTABLISHED。互联网供网未验收。Ubuntu 默认路由经 Wi-Fi，IPv4 forwarding 实测为 1，Mac 为 0。单 function 故障牵连另一 TAP 的退出条件已存在于 b78fadf，5135b4e 打包沿用。原始 control 0 RX 错误的设备侧原因待查。

## 以下为恢复前现场记录

## 结论先读

Mac 与 Ubuntu 当前仍未形成可验收的 USB 网络；故障发生在 UDP discovery/pairing 之前，握手优化没有参与 USB NCM。初始 TAP churn 的原因是 helper 把两个独立 CDC-NCM function 绑在一个 session 生命周期中，任一 function transfer dead 就删除两张 TAP；该逻辑已修复并部署。现场 `lk-ncm0` 因 control interface 0 的 `USB RX error (1)` 退出，`lk-ncm2` 现在稳定，但 Mac `en3/en4` 均 inactive、无 USB IPv6 地址，因此端到端链路仍未修通。

## 当前已核实状态

- SSH 目标仍是用户指定 IP `192.168.31.226`，主机名 `PC260819013`，Ubuntu 22.04，普通用户 `lenema`；不要记录/传递凭据明文。使用 `python3 "$HOME/.dsh/skills/ubuntu-connect/run.py" 192.168.31.226 ...`。
- Ubuntu desktop GUI 早先观测 PID `426347`，`linekin-desktop`；此前安装包版本为 `0.1.0`，运行程序含 `connection-stage` marker。15:24 NCM service PID `963403` active，运行诊断修复 helper。Ubuntu management 网络：Wi-Fi `wlp0s20f3` IPv4 `192.168.31.226/24`，default via `192.168.31.1`；有线 `enp5s0` IPv4 `192.168.0.100/24`。不要停 Wi-Fi 或改这些路由；此轮未重新 ping 管理 IP。
- Mac Linekin 进程 PID `15709` 是较早记录，15:24 现场确认 Mac Wi-Fi `en0` IPv4 `192.168.31.195/24`、default via `192.168.31.1`。Mac `en3/en4` 均 `status: inactive`、无地址；Mac forwarding=0，无 bootpd/helper 运行。不要调整 Wi-Fi/管理网络或开启共享。
- USB 当前确实连接：Ubuntu `lsusb` 显示 `05ac:1905` 在 Bus 001 Device 016，480M，port `1-9.3`。接口驱动 symlink `:1.0` 和 `:1.2` 当前 absent（unbound），`:1.1`、`:1.3` 也是无 driver。内核启动日志对原生 cdc_ncm 重试均有 `bind() failure`。
- 修复前 `helper.c` 的 `session()` 在 `start_port(p0)`、`start_port(p1)` 后打印 active；`while (!stop && !p[0].dead && !p[1].dead)` 会在任一 transfer dead 后同时 cleanup 两端，回到主循环重开。`ip monitor link` 证实 `lk-ncm0/2` 曾反复创建、置 UP、删除；GUI 日志曾记录 `USB discovery retry`、`USB 链路未就绪`、`os error 99` / `os error 98`。
- 系统当前已载入发行版 `cdc_ncm`/`cdc_ether`/`usbnet` 模块（`cdc_ncm` ref `cdc_mbim`），但对 Apple USB 的绑定失败。Ubuntu 内核 `6.8.0-149-generic` headers 已安装。

## 触及的源码与先前尝试

- 工作区 `/Users/ma/workspace/linekin` 保留先前 P0/P1 改动；本次新增 helper 修复与 NCM README、故障交接文档。不要 `reset`、`clean` 或覆盖其它未提交文件。
- `tools/linux-ncm/helper.c`：`session()` 从 214 行开始，per-function map/driver/claim/setup 在 227–289 行，独立 pump/cleanup 在 293–305 行；control 0 现记录 `USB RX error (1)` 并单独释放 TAP。
- `tools/linux-ncm/tap.c`：`tap_open` 通过 `/dev/net/tun` 建立 TAP、netlink 添加 MAC/alias 并 UP。sysfs 证据表明 TAP 实际反复被建立和删除。
- 旧的部署脚本 `.toolchain/ncm-hw2002-start.sh` 不是本轮 USB 端口，硬编码旧 device `001/008` 和临时 helper 哈希；不要直接执行。
- `.toolchain/ncm-backport` 有 `cdc_ncm.c` 和 `.orig`；Mac 本地无 `.ko` 文件。远端未发现 `/tmp/linekin-ncm-final.lXmZnP/linekin-ncm` helper（目录只有空/辅助材料）。`/lib/modules/6.8.0-149-generic/build` 指向 `/usr/src/linux-headers-6.8.0-149-generic`。之前历史记录称对内核做过 backport 并曾真实 USB IPv6 ping 成功，但当前启动日志显示原生模块 bind 失败，当前内存模块是 Ubuntu distro 模块而非此前临时补丁。
- Ubuntu 上本次 build scratch：`/tmp/linekin-p0p1-build-20261209-c7d33d326d`；本次生成 `.deb` 位于旧 target cache 路径 `/tmp/linekin-ipv4ll-release.mCaHUsKu/target/release/bundle/deb/Linekin_0.1.0_amd64.deb`；安装脚本通过 `dpkg -i` 可能 restart NCM service。

## 下一步（15:24 状态）

1. 继续定位 Linux control 0 bulk RX 的 `LIBUSB_TRANSFER_ERROR` 与 Mac USB NIC `media inactive` 的因果关系；可从 libusb/usbfs/AppleUSBNetworking 两端同步采集单次拔插后的日志，当前不假定 function 对应关系。
2. 将最终 helper 纳入 Debian 包并构建；当前远端 `/usr/libexec/linekin-ncm` 已直接更新，旧 helper 备份 `/var/tmp/linekin-ncm-pre-fix-20261209`，上一稳定版本备份 `/var/tmp/linekin-ncm-singleport-20261209`。
3. 取得 Mac/Ubuntu 两侧 IPv6 link-local 后，绑定 USB 接口做双向 ping；只有成功后再查 UDP discovery/pairing 和共享。Ubuntu Wi-Fi default route 与 IPv4 forwarding=0 保持原状。

## 15:24 根因复核与修复状态

- 当前未提交的握手改动集中于 Rust pairing/sharing trace、发现重试和 UI；没有改 `tools/linux-ncm`。因此没有证据表明握手流程优化引入了 USB 故障。
- 内核 `cdc_ncm` 在 2026-12-08 11:59 首次对 `1-9.3:1.0`、`:1.2` 报 `bind() failure`，早于 2026-12-08 20:03 的 `5135b4e feat(linux): package the userspace NCM backend for USB links`；因此原生绑定失败不是该打包提交首次引入。NCM 生命周期缺陷可在本次 helper 源码直接确认；无法仅凭现有日志断定它何时首次触发。握手优化没有改 `tools/linux-ncm`。
- 预先 claim 两组接口后，旧 `session()` 在任一 NCM function transfer dead 时都会退出整个 session，两个 TAP 同时 cleanup；现改为 per-function 独立生命周期。这是 TAP 全组 churn 的代码原因；现场触发事件是 control interface 0 的 USB RX transfer error。
- 最终 helper 用 Ubuntu GCC 编译成功，部署 SHA256 `4402064200fbad962c675787108cdeb87a9f2bf68084f5973f204dc29d284fba`，service PID `963403` active；回滚 timer 在初次核验后撤销。单 function mapping、driver preflight、claim、setup、transfer 失败现各自 cleanup；15:24 control 0 报 `USB RX error (1)` 后仅 control 2 TAP 存活，至 15:43（约 19 分钟）ifindex 仍为 `16073`，IPv6 link-local `fe80::a467:3eff:fe25:4593/64` 存在且期间没有 TAP 重建日志。
- Ubuntu 当前 control interface 0/1 unbound，interface 2/3 由 `usbfs` 占有；Mac en3/en4 于 15:43 均 inactive 且无 IPv6 地址，尚未取得 USB peer ping 或 discovery/pairing 证据。TAP 全组 churn 已修复，但端到端 USB 链路仍未修通；需继续查 control 0 RX I/O failure 和 Mac link inactive。
- 用户态 helper 已直接安装到 Ubuntu `/usr/libexec/linekin-ncm`；上一版已验证修复文件保存在 `/var/tmp/linekin-ncm-singleport-20261209`，原始旧文件在 `/var/tmp/linekin-ncm-pre-fix-20261209`。系统包 `linekin 0.1.0` 尚未重建。Ubuntu Wi-Fi default route `192.168.31.1 dev wlp0s20f3` 保持不变。曾短时加载 `usbmon`，未得到可解释 RX 错误的事务细节，已手动卸载；未改路由/NM profile/forwarding。

## 当前状态和证据限制

修复 helper 后，`linekin-ncm.service` active；control 2 的 TAP ifindex `16073` 自 15:24 至 15:43 约 19 分钟未变，日志无重复 TAP 创建/删除；control 0 已释放。Ubuntu Wi-Fi 与 Ethernet management route 未改，IPv4 forwarding=0；Mac Wi-Fi/forwarding 未改。15:00 的旧回滚命令因 `cp: Text file busy` 失败；15:21 的原子回滚成功恢复中间稳定版；15:24 部署最终版本并当场确认 SHA256、service、TAP ifindex、route 后撤掉 timer。未创建/修改 NM profile、未改 USB ACL。没有 USB IPv6 ping、discovery、pairing 或 sharing 通过证据。

## 修复包验证

Ubuntu 独立目录重打 `linekin 0.1.0 amd64` 后逐文件核验，仅 helper 和校验清单变化。包 SHA256 为 `4c6d14041abb3e48a39bcf0daebb2009e6066101f2eef10c10a9d33e8ce30a24`，包内 helper 与现场运行版本一致。`make -B test` 的 protocol-test 和 handoff-test 均通过。修复包未安装。
