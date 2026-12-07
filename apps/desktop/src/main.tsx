import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { StrictMode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";

type DeviceStatus = {
  hostname: string | null;
  os: string;
  architecture: string;
  version: string;
};

const platforms: Record<string, string> = { macos: "macOS", windows: "Windows", linux: "Linux" };
type Peer = { name: string; platform: string; address: string; pin: string };

type DiscoveredCandidate = { address: string; pin: string; trusted: boolean };

type ShareRole = "supplier" | "receiver";
type SharingStatus = {
  connected: boolean;
  mode: "direct" | "localShares" | "peerShares";
  request: null | { id: string; role: ShareRole };
  awaitingApproval: boolean;
  lastError: string | null;
  supplierAvailable: boolean;
  supplierUnavailableReason: string | null;
  restoring: boolean;
  rollbackError: string | null;
};

const emptySharingStatus: SharingStatus = {
  connected: false,
  mode: "direct",
  request: null,
  awaitingApproval: false,
  lastError: null,
  supplierAvailable: false,
  supplierUnavailableReason: null,
  restoring: false,
  rollbackError: null,
};

function SharingControls({ peer, interfaceName }: { peer?: Peer; interfaceName: string }) {
  const [status, setStatus] = useState<SharingStatus>(emptySharingStatus);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const [refreshKey, setRefreshKey] = useState(0);
  const revision = useRef(0);
  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      const started = revision.current;
      try {
        const current = await invoke<SharingStatus>("sharing_status");
        if (active && started === revision.current) {
          setStatus(current);
          setError("");
        }
      } catch (reason) {
        if (active && started === revision.current) setError(String(reason));
      } finally {
        if (active) timer = setTimeout(refresh, 1500);
      }
    };
    void refresh();
    return () => { active = false; clearTimeout(timer); };
  }, [interfaceName, peer, refreshKey]);

  async function request(role: ShareRole) {
    if (!peer || busy) return;
    revision.current++;
    setBusy(true); setError("");
    try {
      await invoke("sharing_request", { role });
    } catch (reason) { setError(String(reason)); }
    finally {
      revision.current++;
      setRefreshKey((key) => key + 1);
      setBusy(false);
    }
  }

  async function approve(approved: boolean) {
    const request = status.request;
    if (!peer || !request || busy) return;
    revision.current++;
    setBusy(true); setError("");
    try {
      await invoke("sharing_approve", { id: request.id, role: request.role, approved });
    } catch (reason) { setError(String(reason)); }
    finally {
      revision.current++;
      setRefreshKey((key) => key + 1);
      setBusy(false);
    }
  }

  async function cancel() {
    const request = status.request;
    if (!request || busy) return;
    revision.current++;
    setBusy(true); setError("");
    try {
      await invoke("sharing_cancel", { id: request.id });
    } catch (reason) { setError(String(reason)); }
    finally {
      revision.current++;
      setRefreshKey((key) => key + 1);
      setBusy(false);
    }
  }

  const recovering = status.restoring || Boolean(status.rollbackError);
  const awaitingDecision = status.connected && status.mode === "direct" && !recovering;
  const modeText = status.rollbackError ? "网络恢复失败" : status.restoring ? "正在恢复网络" : status.mode === "localShares" ? "本机正在向对端供网" : status.mode === "peerShares" ? "正在接收对端网络" : "仅 USB 直连";
  const roleText = (role: ShareRole) => role === "supplier" ? "由本机供网" : "由对端供网";

  return <section aria-label="协同网络共享">
    <h3>协同供网</h3>
    {!peer && !status.request && !recovering ? <p>先配对 USB 对端，再协同切换供网模式。</p> : <>
      <p>{peer?.name ?? "USB 对端"}：{status.connected ? "安全连接已建立" : "正在连接或等待对端"} · {modeText}</p>
      {peer && status.connected && !status.request && !recovering && <div>
        <button type="button" disabled={busy || !status.supplierAvailable} title={status.supplierUnavailableReason ?? undefined} onClick={() => void request("supplier")}>由本机供网</button>
        <button type="button" disabled={busy} onClick={() => void request("receiver")}>由对端供网</button>
      </div>}
      {!status.supplierAvailable && status.supplierUnavailableReason && <p>{status.supplierUnavailableReason}</p>}
      {status.request && <div role={status.awaitingApproval ? "alert" : "status"}>
        {awaitingDecision && <p>{status.awaitingApproval ? `对端请求：${roleText(status.request.role)}。批准后两端网络设置会协同切换。` : `正在请求：${roleText(status.request.role)}。等待对端确认…`}</p>}
        {!status.connected && <p role="alert">与对端的协同连接已断开；网络状态由后端恢复流程处理，请勿拔线。</p>}
        {awaitingDecision && status.awaitingApproval && <>
          <button type="button" disabled={busy || !status.connected || (!status.supplierAvailable && status.request.role === "supplier")} onClick={() => void approve(true)}>批准</button>
          <button type="button" disabled={busy || !status.connected} onClick={() => void approve(false)}>拒绝</button>
        </>}
        {(!status.restoring || status.rollbackError) && <button type="button" disabled={busy || (!status.connected && !status.rollbackError)} onClick={() => void cancel()}>{status.rollbackError ? "重试恢复" : status.mode === "direct" ? "取消" : "取消共享"}</button>}
      </div>}
      {status.rollbackError && <p role="alert">网络恢复失败：{status.rollbackError}。请重试恢复，暂不要拔线或退出应用。</p>}
      {status.lastError && <p role="alert">协同供网失败：{status.lastError}</p>}
      {error && <p role="alert">{error}</p>}
    </>}
  </section>;
}

function linkLocalV6(addresses: string[]) {
  return addresses.map((address) => address.split("/")[0].split("%")[0]).find((address) => /^fe[89ab][0-9a-f]:/i.test(address));
}

function canReconnect(status: SharingStatus) {
  return !status.connected && status.mode === "direct" && !status.request && !status.restoring && !status.rollbackError;
}

function PairingForm({ addresses, interfaceName }: { addresses: string[]; interfaceName: string }) {
  const [peer, setPeer] = useState<Peer>();
  const [candidates, setCandidates] = useState<DiscoveredCandidate[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [scanError, setScanError] = useState("");
  const [comparisonCode, setComparisonCode] = useState("");
  useEffect(() => { if (comparisonCode) void invoke("pairing_sas_displayed").catch(() => {}); }, [comparisonCode]);
  const preferredPin = useRef<string | undefined>(undefined);
  const reconnectAfter = useRef(0);
  const inFlight = useRef(false);
  const mounted = useRef(true);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  const local = addresses.map((address) => address.split("/")[0]).find((address) => address.startsWith("169.254."));
  const localV6 = linkLocalV6(addresses);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    void listen<string>("pairing-comparison-code", (event) => { if (active && inFlight.current) setComparisonCode(event.payload); }).then((dispose) => {
      if (active) unlisten = dispose; else dispose();
    }, (reason) => { if (active) setError(String(reason)); });
    return () => { active = false; unlisten?.(); };
  }, []);

  useEffect(() => {
    if (!localV6) { setCandidates([]); setPeer(undefined); return; }
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    const scan = async () => {
      try {
        const peers = await invoke<DiscoveredCandidate[]>("discover_peers", { interface: interfaceName, local: localV6 });
        if (active) {
          setCandidates(peers);
          setScanError("");
          const trusted = peers.filter((candidate) => candidate.trusted);
          const candidate = preferredPin.current
            ? trusted.find((item) => item.pin === preferredPin.current)
            : trusted.length === 1 ? trusted[0] : undefined;
          if (candidate && !inFlight.current && Date.now() >= reconnectAfter.current) {
            const sharing = await invoke<SharingStatus>("sharing_status");
            if (active && !inFlight.current && Date.now() >= reconnectAfter.current && canReconnect(sharing)) {
              void pair(candidate, true);
            }
          }
        }
      } catch (reason) {
        if (active) setScanError(String(reason));
      }
      if (active) timer = setTimeout(scan, 3000);
    };
    void scan();
    return () => { active = false; clearTimeout(timer); };
  }, [interfaceName, localV6]);

  async function approveFirstUse(approved: boolean) {
    try { await invoke("approve_pairing", { approved }); setComparisonCode(""); }
    catch (reason) { setError(String(reason)); }
  }

  async function pair(candidate: DiscoveredCandidate, automatic = false) {
    if (!localV6 || inFlight.current) return;
    inFlight.current = true;

    setBusy(true); setError("");
    try {
      const myPin = await invoke<string>("pairing_pin");
      if (!mounted.current) return;
      const listen = myPin.localeCompare(candidate.pin) > 0;
      const paired = await invoke<Peer>("pair_peer", { interface: interfaceName, local: localV6, remote: candidate.address, pin: candidate.pin, listen, trustedOnly: automatic || candidate.trusted });
      if (!mounted.current) return;
      preferredPin.current = paired.pin;
      setPeer(paired);
    } catch (reason) {
      if (mounted.current) setError(String(reason));
    } finally {
      reconnectAfter.current = Date.now() + 5000;
      inFlight.current = false;
      setBusy(false);
    }
  }

  return <>
    {peer && <p>{peer.name} · {peer.platform} · {peer.address}</p>}
    {!localV6 && <p>等待 USB 链路 IPv6 地址。</p>}
    {local && <p>本机 IPv4 直连地址 {local}</p>}
    {localV6 && <p role={scanError ? "alert" : "status"}>{scanError ? `自动发现失败：${scanError}` : candidates.length > 0 ? "已发现 USB 对端。" : "尚未发现对端，正在持续扫描此 USB 接口…"}</p>}
    {candidates.map((candidate) => <div key={candidate.pin}>
      <span>{candidate.address} · {candidate.trusted ? "已配对" : "新设备"}</span>{" "}
      <button type="button" disabled={busy} onClick={() => void pair(candidate)}>{candidate.trusted ? "连接" : "配对并核对验证码"}</button>
    </div>)}
    {busy && <p role="status">正在建立安全连接…</p>}
    {comparisonCode && <section role="alertdialog" aria-label="确认配对验证码"><h3>核对两台设备显示的验证码</h3><strong style={{ fontSize: "2rem", letterSpacing: ".2em" }}>{comparisonCode}</strong><div><button type="button" onClick={() => void approveFirstUse(true)}>一致，批准</button><button type="button" onClick={() => void approveFirstUse(false)}>不一致，拒绝</button></div></section>}
    {error && <p role="alert">{error}</p>}
    <SharingControls key={peer?.pin} peer={peer} interfaceName={interfaceName} />
  </>;
}

type UsbLink = { interface: string; active: boolean | null; addresses: string[] };

function selectUsbLink(links: (UsbLink | null)[]): UsbLink | null {
  if (links.length === 1) return links[0];
  const usable = links.filter((link) => link?.active && linkLocalV6(link.addresses));
  return usable.length === 1 ? usable[0] : null;
}

function App() {
  const [manualInterface, setManualInterface] = useState("");
  const [interfaceInput, setInterfaceInput] = useState("");
  const [interfaces, setInterfaces] = useState<string[]>([]);
  const [refreshKey, setRefreshKey] = useState(0);
  const [interfaceError, setInterfaceError] = useState("");
  const [link, setLink] = useState<UsbLink | null>();
  const [linkFailed, setLinkFailed] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [resetMessage, setResetMessage] = useState("");

  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        if (manualInterface) {
          const status = await invoke<UsbLink | null>("usb_link", { interface: manualInterface });
          if (active) setLink(status);
        } else {
          const names = await invoke<string[]>("usb_interfaces");
          if (!active) return;
          setInterfaces(names);
          const links = await Promise.all(names.map((name) => invoke<UsbLink | null>("usb_link", { interface: name })));
          if (!active) return;
          setLink(selectUsbLink(links));
        }
        if (active) { setLinkFailed(false); setInterfaceError(""); }
      } catch (e) {
        if (active) { setLinkFailed(true); setInterfaceError(String(e)); }
      } finally {
        if (active) timer = setTimeout(refresh, 2500);
      }
    }
    void refresh();
    return () => { active = false; clearTimeout(timer); };
  }, [manualInterface, refreshKey]);
  const [device, setDevice] = useState<DeviceStatus>();
  const [failed, setFailed] = useState(false);
  const interfaceName = manualInterface || link?.interface || "";

  async function restoreNetwork() {
    setResetting(true);
    setResetMessage("");
    try {
      await invoke("linux_network_mode", { interface: interfaceName, mode: "restore" });
      setResetMessage("已请求恢复 Linekin 管理前的 USB 网络配置。");
    } catch (error) {
      setResetMessage(`恢复原配置失败：${String(error)}`);
    } finally {
      setResetting(false);
    }
  }

  function chooseInterface(name: string) {
    setManualInterface(name);
    setInterfaceInput(name);
    setLink(undefined);
    setLinkFailed(false);
    setResetMessage("");
    setRefreshKey((key) => key + 1);
  }

  useEffect(() => {
    let active = true;
    invoke<DeviceStatus>("device_status").then(
      (status) => { if (active) setDevice(status); },
      () => { if (active) setFailed(true); },
    );
    return () => { active = false; };
  }, []);

  const addresses = !linkFailed && link?.active && link.interface === interfaceName ? link.addresses : [];
  return (
    <main>
      <h1>Linekin</h1>
      <p>设备直连与网络共享</p>
      <section aria-label="USB 直连">
        <h2>USB 直连</h2>
        <button type="button" disabled={resetting} onClick={() => chooseInterface("")}>自动查找 USB 网卡</button>
        {interfaces.length > 0 && <ul>{interfaces.map((name) => <li key={name}><button type="button" disabled={resetting} onClick={() => chooseInterface(name)}>{name}</button></li>)}</ul>}
        <form onSubmit={(event) => {
          event.preventDefault();
          const name = interfaceInput.trim();
          if (!resetting && name) chooseInterface(name);
        }}>
          <label>网络接口 <input value={interfaceInput} onChange={(event) => setInterfaceInput(event.target.value)} disabled={resetting} required /></label>
          <button type="submit" disabled={resetting}>应用接口</button>
        </form>
        {linkFailed ? <p role="alert">无法读取 USB 接口：{interfaceError}</p> : link === null ? <p>{manualInterface ? "未找到选定的 USB 接口。" : interfaces.length > 1 ? "检测到多个 USB 接口，请选择用于连接对端的接口。" : "等待 USB 网卡，请检查直连线和驱动。"}</p> : link ? (
          <>
            <p>{link.interface} · {link.active === null ? "状态未知" : link.active ? "链路已激活" : "链路未激活"}</p>
            {link.active && <p>{link.addresses.join(" · ") || "尚无 IP 地址"}</p>}
          </>
        ) : <p>正在读取接口状态…</p>}
        {device?.os === "linux" && <button type="button" disabled={resetting || !link || linkFailed} onClick={() => void restoreNetwork()}>恢复原配置</button>}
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
          <PairingForm key={`${interfaceName}:${linkLocalV6(addresses) ?? "offline"}`} addresses={addresses} interfaceName={interfaceName} />
        </section>
      </div>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><App /></StrictMode>);
