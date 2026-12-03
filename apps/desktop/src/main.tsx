import { invoke } from "@tauri-apps/api/core";
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";

type DeviceStatus = {
  hostname: string | null;
  os: string;
  architecture: string;
  version: string;
};

const platforms: Record<string, string> = { macos: "macOS", windows: "Windows", linux: "Linux" };
type Peer = { name: string; platform: string; address: string };

function PairingForm({ addresses, interfaceName }: { addresses: string[]; interfaceName: string }) {
  const [fingerprint, setFingerprint] = useState("");
  const [remotePin, setRemotePin] = useState("");
  const [remote, setRemote] = useState("");
  const [peer, setPeer] = useState<Peer>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const local = addresses.map((address) => address.split("/")[0]).find((address) => address.startsWith("169.254."));

  async function pair(listen: boolean) {
    if (!local || !remote.trim() || !remotePin.trim()) return;
    setBusy(true);
    setError("");
    try {
      setPeer(await invoke<Peer>("pair_peer", {
        interface: interfaceName, local: `${local}:42791`, remote: `${remote.trim()}:42791`, pin: remotePin, listen,
      }));
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      {peer && local && <p>{peer.name} · {peer.platform} · {peer.address}{" "}<button onClick={() => {
        void navigator.clipboard.writeText(peer.address).catch((reason) => setError(`复制失败：${String(reason)}`));
      }}>复制 IP</button></p>}
      {!local && <p>等待 USB 链路本地 IPv4 地址。</p>}
      {local && <p>本机直连地址 {local}</p>}
      <button disabled={!local || busy} onClick={() => {
        void invoke<string>("pairing_pin").then(setFingerprint, (reason) => setError(String(reason)));
      }}>显示本机指纹</button>
      {fingerprint && <p><code style={{ overflowWrap: "anywhere" }}>{fingerprint}</code></p>}
      <label>对端直连 IPv4 <input value={remote} onChange={(event) => setRemote(event.target.value)} disabled={busy} /></label>
      <label>对端指纹 <input value={remotePin} onChange={(event) => setRemotePin(event.target.value)} disabled={busy} /></label>
      <div>
        <button disabled={!local || !fingerprint || !remote || !remotePin || busy} onClick={() => void pair(true)}>等待对端</button>
        <button disabled={!local || !fingerprint || !remote || !remotePin || busy} onClick={() => void pair(false)}>连接对端</button>
      </div>
      {busy && <p role="status">正在配对，最多等待 30 秒。</p>}
      {error && <p role="alert">{error}</p>}
    </>
  );
}

type UsbLink = { interface: string; active: boolean | null; addresses: string[] };

function App() {
  const [interfaceName, setInterfaceName] = useState("en3");
  const [interfaceInput, setInterfaceInput] = useState("en3");
  const [link, setLink] = useState<UsbLink | null>();
  const [linkFailed, setLinkFailed] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [resetMessage, setResetMessage] = useState("");
  const [managed, setManaged] = useState(false);

  async function setMode(mode: string) {
    setResetting(true);
    setResetMessage("");
    if (mode !== "restore") setManaged(true);
    try {
      await invoke("linux_network_mode", { interface: interfaceName, mode });
      if (mode === "restore") setManaged(false);
      setResetMessage(mode === "restore" ? "已恢复原配置。" : "已应用 USB 网络配置。");
    } catch (error) {
      setResetMessage(String(error));
    } finally {
      setResetting(false);
    }
  }

  async function resetDhcp() {
    setResetting(true);
    setResetMessage("");
    try {
      await invoke("reset_usb_dhcp", { interface: link?.interface ?? "en3" });
      setResetMessage("已重新启动 DHCP，地址会随接口状态更新。");
    } catch (error) {
      setResetMessage(`重置 DHCP 失败：${String(error)}`);
    } finally {
      setResetting(false);
    }
  }

  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const status = await invoke<UsbLink | null>("usb_link", { interface: interfaceName });
        if (active) {
          setLink(status);
          setLinkFailed(false);
        }
      } catch {
        if (active) setLinkFailed(true);
      } finally {
        if (active) timer = setTimeout(refresh, 2500);
      }
    }
    void refresh();
    return () => { active = false; clearTimeout(timer); };
  }, [interfaceName]);
  const [device, setDevice] = useState<DeviceStatus>();
  const [failed, setFailed] = useState(false);
  const [linuxInterfaces, setLinuxInterfaces] = useState<string[]>([]);

  function refreshLinuxInterfaces() {
    void invoke<string[]>("linux_usb_interfaces").then(setLinuxInterfaces, (error) => {
      setResetMessage(`无法读取 USB 接口：${String(error)}`);
    });
  }

  useEffect(() => {
    if (device?.os !== "linux") return;
    let active = true;
    void invoke<string[]>("linux_usb_interfaces").then((names) => {
      if (active) setLinuxInterfaces(names);
    }, (error) => {
      if (active) setResetMessage(`无法读取 USB 接口：${String(error)}`);
    });
    return () => { active = false; };
  }, [device?.os]);

  useEffect(() => {
    let active = true;
    invoke<DeviceStatus>("device_status").then(
      (status) => { if (active) setDevice(status); },
      () => { if (active) setFailed(true); },
    );
    return () => { active = false; };
  }, []);

  return (
    <main>
      <h1>Linekin</h1>
      <p>设备直连与网络共享</p>
      <section aria-label="USB 直连">
        <h2>USB 直连</h2>
        {device?.os === "linux" && <button type="button" onClick={refreshLinuxInterfaces}>查找 USB 网卡</button>}
        {linuxInterfaces.length > 0 && <ul>{linuxInterfaces.map((name) => <li key={name}><button type="button" disabled={resetting || managed} onClick={() => { setInterfaceInput(name); setInterfaceName(name); }}>{name}</button></li>)}</ul>}
        <form onSubmit={(event) => {
          event.preventDefault();
          const name = interfaceInput.trim();
          if (resetting || managed || !name || name === interfaceName) return;
          setLink(undefined);
          setLinkFailed(false);
          setResetMessage("");
          setInterfaceName(name);
        }}>
          <label>网络接口 <input value={interfaceInput} onChange={(event) => setInterfaceInput(event.target.value)} disabled={resetting} required /></label>
          <button type="submit" disabled={resetting}>应用接口</button>
        </form>
        {linkFailed ? <p>无法读取接口状态</p> : link === null ? <p>{device?.os === "linux" ? "请选择检测到的 USB 网卡。若列表为空，请确认直连线和 CDC-NCM 驱动。" : "此平台的接口检测待接入"}</p> : link ? (
          <>
            <p>{link.interface} · {link.active === null ? "状态未知" : link.active ? "链路已激活" : "链路未激活"}</p>
            {link.active && <p>{link.addresses.join(" · ") || "尚无 IP 地址"}</p>}
          </>
        ) : <p>正在读取接口状态…</p>}
        {device?.os === "linux" && (
          <div>
            <button disabled={resetting || linkFailed || !link || link.active === false} onClick={() => void setMode("direct")}>仅直连</button>
            <button disabled={resetting || linkFailed || !link || link.active === false} onClick={() => void setMode("share")}>本机供网</button>
            <button disabled={resetting || linkFailed || !link || link.active === false} onClick={() => void setMode("receive")}>接收供网</button>
            <button disabled={resetting || !managed} onClick={() => void setMode("restore")}>恢复原配置</button>
          </div>
        )}
        {device?.os === "macos" && link?.active && !linkFailed && (
          <>
            <button type="button" disabled={resetting} onClick={() => void resetDhcp()}>
              {resetting ? "正在重置…" : "重置 USB DHCP"}
            </button>
            <p>接收供网时刷新租约，退出供网后清除旧网关和 DNS。此操作需要 macOS 管理员授权。</p>
            <button type="button" disabled={resetting} onClick={() => {
              void invoke("open_mac_sharing").catch((error) => setResetMessage(String(error)));
            }}>打开 macOS 互联网共享设置</button>
          </>
        )}
        {resetMessage && <p role="status">{resetMessage}</p>}
      </section>
      <div className="devices" aria-label="连接状态" aria-live="polite">
        <section>
          <h2>本机</h2>
          {device ? (
            <dl>
              <dt>主机名</dt><dd>{device.hostname ?? "未知"}</dd>
              <dt>系统</dt><dd>{platforms[device.os] ?? device.os} · {device.architecture}</dd>
              <dt>应用版本</dt><dd>{device.version}</dd>
            </dl>
          ) : <p>{failed ? "无法读取本机信息，请在桌面应用中重试。" : "正在读取本机信息…"}</p>}
        </section>
        <span aria-hidden="true">···</span>
        <section>
          <h2>对端设备</h2>
          <PairingForm interfaceName={interfaceName} key={`${interfaceName}:${!linkFailed && link?.active ? link.addresses.join(",") : "offline"}`} addresses={!linkFailed && link?.active ? link.addresses : []} />
        </section>
      </div>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><App /></StrictMode>);
