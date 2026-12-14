import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { StrictMode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";
import "./home-layout.css";
import WindowChrome from "./WindowChrome";
import SystemDetails, { type SystemDetailsData } from "./SystemDetails";
import SystemMark from "./SystemMark";
import "./diagnostics-layout.css";
import AboutPage from "./AboutPage";
import { LanguageProvider, Localize, ThemeProvider, useTheme, translate, useLanguage, type Language } from "./i18n";
import { backendLabel, canReconnect, linkLocalV6, liveSharingStatus, resolveUsbLink, type UsbLink } from "./usbLink";
import { initialTheme, resolveTheme, themeStorageKey, type ThemePreference } from "./theme";

const brandLogo = new URL("../src-tauri/icons/icon.png", import.meta.url).href;

type DeviceStatus = { distroId?: string; distroLike?: string[]; hostname: string | null; os: string; architecture: string; version: string };
const platforms: Record<string, string> = { macos: "macOS", windows: "Windows", linux: "Linux" };
type Peer = { trusted?: boolean; details?: SystemDetailsData; name: string; platform: string; address: string; pin: string };
type DiscoveredCandidate = { address: string; pin: string; trusted: boolean };
type ShareRole = "supplier" | "receiver";
type PeerProfile = Pick<Peer, "pin" | "name" | "platform"> & { details: SystemDetailsData };
type SharingStatus = { peerProfile?: PeerProfile | null; connected: boolean; disconnected?: boolean; reconnecting?: boolean; mode: "direct" | "localShares" | "peerShares"; request: null | { id: string; role: ShareRole }; awaitingApproval: boolean; lastError: string | null; supplierAvailable: boolean; supplierUnavailableReason: string | null; restoring: boolean; rollbackError: string | null; peerPin?: string | null; interface?: string | null; listening?: boolean; connectionAttempts?: number; lastConnectedAt?: number | null; attemptId?: string | null };
const emptySharingStatus: SharingStatus = { connected: false, mode: "direct", request: null, awaitingApproval: false, lastError: null, supplierAvailable: false, supplierUnavailableReason: null, restoring: false, rollbackError: null };
const icon = (name: string) => <svg className="ic" aria-hidden="true"><use href={`#${name}`} /></svg>;


function localIPv4(addresses: string[]) {
  return addresses.map(address => address.split("/")[0]).find(ip => /^\d{1,3}(?:\.\d{1,3}){3}$/.test(ip));
}
function peerIP(peer: Peer) {
  return peer.details?.usbIpv4 || (peer.details ? "暂无 IPv4" : "正在获取 IPv4…");
}
type ConnectionStageEvent = {
  attemptId: string;
  seq: number;
  stage: string;
  outcome: string;
  retryable: boolean;
  localPin?: string | null;
  localEndpoint?: string | null;
  peerEndpoint?: string | null;
  elapsedMs?: number;
  timestampUnixMs?: number;
  interface: string | null;
  peerPin: string | null;
  message: string | null;
};

const stageLabels: Record<string, string> = {
  link_ready: "USB 链路已就绪",
  discovery_started: "正在自动发现对端",
  peer_discovered: "已发现对端",
  pairing_started: "正在建立 TLS 配对",
  pairing_authenticated: "TLS 配对已完成，正在验证身份",
  approval_required: "等待核对并批准安全码",
  approval_completed: "安全码已批准",
  trust_saved: "设备身份已保存",
  sharing_starting: "正在建立共享 TLS 通道",
  sharing_connected: "共享 TLS 通道已连接",
  retrying: "共享通道正在重连",
  failed: "连接失败",
  cancelled: "连接已取消",
};

function SharingControls({ peer, status, statusError, refreshStatus }: {
  peer?: Peer;
  status: SharingStatus;
  statusError: string;
  refreshStatus: () => void;
}) {
  const language = useLanguage();
  const [busy, setBusy] = useState(false); const [error, setError] = useState(""); const revision = useRef(0);
  async function run(command: string, args: Record<string, unknown>) { if (busy) return; revision.current++; setBusy(true); setError(""); try { await invoke(command, args); } catch (reason) { setError(String(reason)); } finally { revision.current++; refreshStatus(); setBusy(false); } }
  const request = status.request; const recovering = status.restoring || Boolean(status.rollbackError); const awaitingDecision = status.connected && status.mode === "direct" && !recovering;
  const mode = status.rollbackError ? "网络恢复失败" : status.restoring ? "正在恢复网络" : status.mode === "localShares" ? "本机正在向对端供网" : status.mode === "peerShares" ? "正在接收对端网络" : "仅 USB 直连";
  if (!peer && !request && !recovering) return null;
  return <Localize><section className="focus share-panel" aria-label="协同网络共享"><div className="head share-heading"><h2>协同供网</h2><span className={`status ${status.connected ? "online" : "offline"}`}>{status.connected ? "安全连接已建立" : "等待连接"}</span></div>
     <p className="context share-mode">{peer?.name ?? "USB 对端"} · {mode}</p>
     {peer && status.connected && !request && !recovering && <div className="choices share-actions"><button className="act primary" type="button" disabled={busy || !status.supplierAvailable} title={status.supplierUnavailableReason ?? undefined} onClick={() => void run("sharing_request", { role: "supplier" })}>由本机供网</button><button className="act" type="button" disabled={busy} onClick={() => void run("sharing_request", { role: "receiver" })}>由对端供网</button></div>}
     {!status.supplierAvailable && status.supplierUnavailableReason && <p className="notice">{status.supplierUnavailableReason}</p>}
     {request && <div className="notice" role={status.awaitingApproval ? "alert" : "status"}>{awaitingDecision && <p>{status.awaitingApproval ? `对端请求：${request.role === "supplier" ? "由本机供网" : "由对端供网"}。批准后两端网络设置会协同切换。` : `正在请求：${request.role === "supplier" ? "由本机供网" : "由对端供网"}。等待对端确认…`}</p>}{!status.connected && <p role="alert">协同连接已断开；后端正在处理网络恢复，请勿拔线。</p>}
       {awaitingDecision && status.awaitingApproval && <div className="choices"><button className="act primary" type="button" disabled={busy || !status.connected || (!status.supplierAvailable && request.role === "supplier")} onClick={() => void run("sharing_approve", { id: request.id, role: request.role, approved: true })}>批准</button><button className="act" type="button" disabled={busy || !status.connected} onClick={() => void run("sharing_approve", { id: request.id, role: request.role, approved: false })}>拒绝</button></div>}
       {(!status.restoring || status.rollbackError) && <button className="act" type="button" disabled={busy || (!status.connected && !status.rollbackError)} onClick={() => void run("sharing_cancel", { id: request.id })}>{status.rollbackError ? "重试恢复" : status.mode === "direct" ? "取消申请" : "取消共享"}</button>}</div>}
     {status.rollbackError && <p className="notice" role="alert">{translate("网络恢复失败：", language)}{status.rollbackError}{translate("。请重试恢复，暂不要拔线或退出应用。", language)}</p>}{status.lastError && !status.disconnected && <p role="alert">{translate("协同供网失败：", language)}{status.lastError}</p>}{statusError && <p role="alert">{statusError}</p>}{error && <p role="alert">{error}</p>}
   </section></Localize>;
}
function PairingForm({ device, addresses, interfaceName, peer, setPeer }: { device?: DeviceStatus | null; addresses: string[]; interfaceName: string; peer?: Peer; setPeer: React.Dispatch<React.SetStateAction<Peer | undefined>> }) {
  const language = useLanguage();
  const [candidates, setCandidates] = useState<DiscoveredCandidate[]>([]); const [busy, setBusy] = useState(false); const [error, setError] = useState(""); const [scanError, setScanError] = useState(""); const [comparisonCode, setComparisonCode] = useState("");
  const [connectionEvent, setConnectionEvent] = useState<ConnectionStageEvent>(); const [phaseSince, setPhaseSince] = useState<number>(); const [clock, setClock] = useState(Date.now());
  const [snapshot, setSharingStatus] = useState<SharingStatus>(emptySharingStatus); const [sharingStatusError, setSharingStatusError] = useState(""); const [statusRefresh, setStatusRefresh] = useState(0);
  const preferredPin = useRef<string | undefined>(undefined); const reconnectAfter = useRef(0); const inFlight = useRef(false); const mounted = useRef(true); const localV6 = linkLocalV6(addresses);
  const sharingStatus = liveSharingStatus(snapshot, interfaceName, localV6, sharingStatusError);
  const currentAttempt = useRef({ id: "", seq: -1 }); const retiredAttempts = useRef(new Set<string>()); const operationOpen = useRef(false); const operationPeerPin = useRef<string | undefined>(undefined); const autoReconnectPaused = useRef(false); const wasConnected = useRef(false); const generation = useRef(0); const latestStatus = useRef(sharingStatus); latestStatus.current = sharingStatus;
  useLayoutEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const refreshSharingStatus = () => setStatusRefresh(value => value + 1);
  useEffect(() => {
    let active = true; let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      try { const current = await invoke<SharingStatus>("sharing_status"); if (active) { setSharingStatus(current); setSharingStatusError(""); if (current.connected) wasConnected.current = true; } }
      catch (reason) { if (active) setSharingStatusError(String(reason)); }
      finally { if (active) timer = setTimeout(refresh, 1000); }
    };
    void refresh(); return () => { active = false; clearTimeout(timer); };
  }, [interfaceName, statusRefresh]);
  useEffect(() => {
    const profile = sharingStatus.peerProfile;
    if (!profile || !sharingStatus.peerPin) return;
    const details = profile.details;
    setPeer((previous: Peer | undefined) => ({
      ...previous,
      ...profile,
      details,
      address: candidates.find(candidate => candidate.pin === sharingStatus.peerPin)?.address ?? previous?.address ?? "",
      trusted: true,
    }));
    preferredPin.current = sharingStatus.peerPin;
  }, [sharingStatus.peerProfile, sharingStatus.peerPin, candidates]);
  useEffect(() => {
    let active = true;
    void invoke<Peer | null>("cached_peer_profile").then(profile => {
      if (active && profile?.pin) setPeer(profile);
    }).catch(reason => { if (active) setError(String(reason)); });
    return () => { active = false; };
  }, [interfaceName]);
  useEffect(() => {
    const profile = sharingStatus.peerProfile;
    if (!sharingStatus.connected || !profile) return;
    if (!peer || profile.pin !== peer.pin) {
      setPeer({ ...profile, details: profile.details, address: candidates.find(candidate => candidate.pin === profile.pin)?.address ?? "", trusted: true });
      preferredPin.current = profile.pin;
      return;
    }
    if (profile.name !== peer.name || profile.platform !== peer.platform || JSON.stringify(profile.details) !== JSON.stringify(peer.details)) setPeer({ ...peer, ...profile });
  }, [sharingStatus.connected, sharingStatus.peerProfile, candidates]);
  useEffect(() => {
    let active = true; let unlisten: (() => void) | undefined;
    void listen<ConnectionStageEvent>("connection-stage", ({ payload }) => {
      if (!active || !payload || typeof payload.attemptId !== "string" || !Number.isSafeInteger(payload.seq) || typeof payload.stage !== "string" || typeof payload.outcome !== "string") return;
      if (payload.interface && payload.interface !== interfaceName) return;
      if (latestStatus.current.interface && latestStatus.current.interface !== interfaceName && payload.attemptId === latestStatus.current.attemptId) return;
      if (operationPeerPin.current && payload.peerPin && payload.peerPin.toLowerCase() !== operationPeerPin.current.toLowerCase()) return;
      const current = currentAttempt.current;
      const statusAttempt = latestStatus.current.attemptId;
      const isPairingLifecycle = ["pairing_started", "approval_required", "approval_completed", "trust_saved", "sharing_starting", "sharing_connected", "retrying", "failed"].includes(payload.stage);
      if (isPairingLifecycle) {
        const isSharingLifecycle = payload.attemptId === statusAttempt && ["sharing_starting", "sharing_connected", "retrying", "failed"].includes(payload.stage);
        if (current.id && payload.attemptId !== current.id && !isSharingLifecycle) return;
        if (current.id && payload.attemptId === current.id && payload.seq <= current.seq) return;
        if (current.id && isSharingLifecycle && payload.attemptId !== current.id) currentAttempt.current = { id: payload.attemptId, seq: current.seq };
        if (!current.id && !operationOpen.current && !isSharingLifecycle) return;
        if (!current.id) currentAttempt.current = { id: payload.attemptId, seq: -1 };
      } else {
        if (current.id && current.id !== payload.attemptId && operationOpen.current) return;
        if (current.id === payload.attemptId && payload.seq <= current.seq) return;
        if (retiredAttempts.current.has(payload.attemptId)) return;
        currentAttempt.current = { id: payload.attemptId, seq: -1 };
      }
      currentAttempt.current.seq = payload.seq;
      setConnectionEvent(payload);
      setPhaseSince(Date.now());
      if ((payload.stage === "failed" || payload.outcome === "failed" || payload.outcome === "cancelled") && !payload.retryable && isPairingLifecycle && payload.stage !== "retrying") autoReconnectPaused.current = true;
      if (payload.stage === "sharing_connected" && payload.outcome === "succeeded") { autoReconnectPaused.current = false; }
    }).then(dispose => { if (active) unlisten = dispose; else dispose(); }, reason => { if (active) setError(String(reason)); });
    return () => { active = false; unlisten?.(); };
  }, [interfaceName, sharingStatus.attemptId]);
  useEffect(() => { if (comparisonCode) void invoke("pairing_sas_displayed").catch(() => {}); }, [comparisonCode]);
  useEffect(() => { let active = true; let unlisten: (() => void) | undefined; void listen<string>("pairing-comparison-code", (event) => { if (active && inFlight.current) { setComparisonCode(event.payload); setPhaseSince(Date.now()); } }).then((dispose) => { if (active) unlisten = dispose; else dispose(); }, (reason) => { if (active) setError(String(reason)); }); return () => { active = false; unlisten?.(); }; }, []);
  useEffect(() => { const timer = setInterval(() => setClock(Date.now()), 1000); return () => clearInterval(timer); }, []);
  useEffect(() => {
    if (!localV6) return;
    let active = true; let timer: ReturnType<typeof setTimeout>;
    const scan = async () => {
      try {
        const peers = await invoke<DiscoveredCandidate[]>("discover_peers", { interface: interfaceName, local: localV6 });
        if (active) {
          setCandidates(peers); setScanError("");
          const trusted = peers.filter(candidate => candidate.trusted);
          const candidate = preferredPin.current ? trusted.find(item => item.pin === preferredPin.current) : trusted.length === 1 ? trusted[0] : undefined;
          if (candidate && !latestStatus.current.connected && !autoReconnectPaused.current && !inFlight.current && Date.now() >= reconnectAfter.current) {
            const status = await invoke<SharingStatus>("sharing_status");
            if (active && !latestStatus.current.connected && !autoReconnectPaused.current && !inFlight.current && Date.now() >= reconnectAfter.current && canReconnect(status, interfaceName, candidate.pin, peers.length)) void pair(candidate, true);
          }
        }
      } catch (reason) { if (active) setScanError(String(reason)); }
      if (active) timer = setTimeout(scan, 3000);
    };
    void scan(); return () => { active = false; clearTimeout(timer); };
  }, [interfaceName, localV6]);
  async function pair(candidate: DiscoveredCandidate, automatic = false) {
    if (!localV6 || inFlight.current) return;
    inFlight.current = true; setBusy(true); setError(""); setComparisonCode(""); autoReconnectPaused.current = false; operationPeerPin.current = candidate.pin; operationOpen.current = true; generation.current += 1;
    if (currentAttempt.current.id) retiredAttempts.current.add(currentAttempt.current.id);
    currentAttempt.current = { id: "", seq: -1 }; setConnectionEvent(undefined); setPhaseSince(Date.now());
    const thisGeneration = generation.current;
    try {
      const myPin = await invoke<string>("pairing_pin"); if (!mounted.current || thisGeneration !== generation.current) return;
      const listenFirst = myPin.localeCompare(candidate.pin) > 0;
      const paired = await invoke<Peer>("pair_peer", { interface: interfaceName, local: localV6, remote: candidate.address, pin: candidate.pin, listen: listenFirst, trustedOnly: automatic || candidate.trusted });
      if (!mounted.current || thisGeneration !== generation.current) return;
      preferredPin.current = paired.pin; setPeer(paired); refreshSharingStatus();
    } catch (reason) { if (mounted.current) { setError(String(reason)); autoReconnectPaused.current = true; } }
    finally { if (thisGeneration === generation.current) { operationOpen.current = false; reconnectAfter.current = Date.now() + 5000; inFlight.current = false; setBusy(false); refreshSharingStatus(); } }
  }
  async function approve(approved: boolean) { try { await invoke("approve_pairing", { approved }); setComparisonCode(""); setPhaseSince(Date.now()); if (!approved) setError("已拒绝此次配对，未保存信任。"); } catch (reason) { setError(String(reason)); } }
  async function retryConnection() {
    const targetPin = peer?.pin ?? connectionEvent?.peerPin ?? preferredPin.current;
    let available = candidates;
    let candidate = available.find(item => item.trusted && (!targetPin || item.pin.toLowerCase() === targetPin.toLowerCase()));
    if (!candidate) {
      try { available = await invoke<DiscoveredCandidate[]>("discover_peers", { interface: interfaceName, local: localV6 }); setCandidates(available); }
      catch (reason) { setError(String(reason)); return; }
      candidate = available.find(item => item.trusted && (!targetPin || item.pin.toLowerCase() === targetPin.toLowerCase()));
    }
    if (!candidate) { setError("尚未发现匹配的可信设备，请确认 USB 链路后重试。"); return; }
    void pair(candidate, true);
  }
  const local = localIPv4(addresses) || localV6;
  const linkReady = Boolean(localV6 && addresses.length);
  const shareFailed = !sharingStatus.disconnected && !sharingStatus.reconnecting && Boolean(sharingStatus.lastError || (connectionEvent?.stage === "failed" && !connectionEvent.retryable));
  const shareConnected = sharingStatus.connected;
  const shareReconnecting = !sharingStatus.disconnected && !shareConnected && (sharingStatus.reconnecting || connectionEvent?.stage === "retrying" || wasConnected.current || Boolean(connectionEvent?.stage === "sharing_starting" && connectionEvent.outcome === "retrying"));
  const shareConnecting = !shareConnected && !shareFailed && !shareReconnecting && (busy || Boolean(peer && (connectionEvent?.stage === "sharing_starting" || connectionEvent?.stage === "trust_saved")));
  const shareLabel = !linkReady ? "共享通道未连接" : shareConnected ? "共享 TLS 已连接" : sharingStatus.disconnected ? "连接已中断" : shareFailed ? "共享 TLS 连接失败" : shareReconnecting ? "共享 TLS 重连中" : shareConnecting ? "正在建立共享 TLS" : "共享通道未连接";
  const eventLabel = shareConnected ? "身份已配对" : sharingStatus.disconnected ? "连接已中断" : connectionEvent?.stage === "sharing_connected" ? "身份已配对" : connectionEvent ? stageLabels[connectionEvent.stage] ?? connectionEvent.message ?? "连接处理中" : busy ? (comparisonCode ? "等待核对并批准安全码" : "正在建立 TLS 配对") : peer ? "身份已配对" : "尚未开始 TLS 配对";
  const elapsed = phaseSince === undefined ? "" : `${Math.floor(Math.max(0, clock - phaseSince) / 60000).toString().padStart(2, "0")}:${(Math.floor(Math.max(0, clock - phaseSince) / 1000) % 60).toString().padStart(2, "0")}`;
  const retryAvailable = !shareConnected && (Boolean(sharingStatus.disconnected) || Boolean(sharingStatus.lastError) || Boolean(connectionEvent?.retryable && (connectionEvent.stage === "failed" || connectionEvent.outcome === "failed")));
  const discoveredText = sharingStatus.disconnected ? "连接已中断" : scanError ? "自动发现失败" : candidates.length ? "已发现 USB 对端" : localV6 ? "正在自动发现对端" : "等待 USB 链路";
  const activeMessage = sharingStatus.disconnected || sharingStatus.reconnecting ? null : connectionEvent?.stage === "failed" ? connectionEvent.message : sharingStatus.lastError;
  return <Localize><>
    <section className="home-topology" aria-label="设备连接">
      <div className="home-end"><span className="home-device-icon"><SystemMark os={device?.os ?? ""} distroId={device?.distroId} distroLike={device?.distroLike} /></span><small>本机</small><strong>{device?.hostname || translate("本机", language)}</strong><span>{localIPv4(addresses) ?? interfaceName}</span></div>
      <div className="home-wire" data-active={linkReady}><span>{sharingStatus.mode === "localShares" ? "→" : sharingStatus.mode === "peerShares" ? "←" : icon("usb")}</span><small>{linkReady ? (sharingStatus.mode === "direct" ? "USB 直连" : "USB 供网") : "等待 USB 链路"}</small></div>
      <div className="home-end"><span className="home-device-icon"><SystemMark os={peer?.platform ?? ""} distroId={peer?.details?.distroId} distroLike={peer?.details?.distroLike} /></span><small>对端</small><strong>{peer?.name ?? "发现设备"}</strong><span>{peer ? peerIP(peer) : discoveredText}</span></div>
    </section>
    <div className="home-panels">
    <section className="connection-overview" aria-label="设备连接状态"><h3>连接状态</h3>
      <div className="connection-row"><b>USB 本机链路</b><span className={linkReady ? "connection-ok" : "connection-wait"}>{linkReady ? "USB 链路已就绪" : "等待 USB 链路和 IPv6 地址"}</span></div>
      <div className="connection-row"><b>自动发现</b><span className={candidates.length ? "connection-ok" : scanError ? "connection-failed" : "connection-wait"}>{discoveredText}</span></div>
      <div className="connection-row"><b>TLS 配对与身份验证</b><span className={shareConnected ? "connection-ok" : connectionEvent?.stage === "failed" ? "connection-failed" : busy || connectionEvent ? "connection-wait" : ""}>{translate(eventLabel, language)}{!shareConnected && elapsed && (busy || connectionEvent) ? ` · ${translate("已耗时", language)} ${elapsed}` : ""}</span></div>
      <div className="connection-row"><b>共享 TLS 通道</b><span className={shareConnected ? "connection-ok" : shareFailed ? "connection-failed" : "connection-wait"}>{translate(shareLabel, language)}</span></div>
      {activeMessage && <p className="connection-message" role="alert">{activeMessage}</p>}
      {retryAvailable && <button className="act" type="button" onClick={() => void retryConnection()}>重试连接</button>}
    </section>
    <SharingControls peer={peer} status={sharingStatus} statusError={sharingStatusError} refreshStatus={refreshSharingStatus} />
    </div>
    {!peer && candidates.map(candidate => <div className="device-row" key={candidate.pin}><span>{candidate.address} · {candidate.trusted ? "已配对" : "新设备"}</span><button className={`tool ${candidate.trusted ? "candidate-connect" : "candidate-pair"}`} type="button" disabled={busy} onClick={() => void pair(candidate)}>{candidate.trusted ? "连接" : "配对"}</button></div>)}
    {comparisonCode && <section className="pair-code" role="alertdialog" aria-label="确认配对验证码"><h3>核对两台设备显示的六位数字</h3><strong>{comparisonCode}</strong><p>只有两端显示完全一致时才批准；不一致请拒绝。</p><div className="choices"><button className="act primary" type="button" onClick={() => void approve(true)}>一致，批准</button><button className="act" type="button" onClick={() => void approve(false)}>不一致，拒绝</button></div></section>}
    {error && <p className="notice" role="alert">{error}</p>}

  </></Localize>;
}
const languageStorageKey = "linekin.language";
function App() {
  const [theme, setTheme] = useState<ThemePreference>(initialTheme);
  const [systemDark, setSystemDark] = useState(() => window.matchMedia("(prefers-color-scheme: dark)").matches);
  const [language, setLanguage] = useState<Language>(() => { try { return localStorage.getItem(languageStorageKey) === "en" ? "en" : "zh"; } catch { return "zh"; } });
  useLayoutEffect(() => {
    document.documentElement.dataset.theme = resolveTheme(theme, systemDark);
    try { localStorage.setItem(themeStorageKey, theme); } catch { /* Keep the in-memory selection. */ }
  }, [theme, systemDark]);
  useEffect(() => {
    const query = window.matchMedia("(prefers-color-scheme: dark)");
    const update = () => setSystemDark(query.matches);
    query.addEventListener("change", update);
    update();
    return () => query.removeEventListener("change", update);
  }, []);
  useEffect(() => {
    document.documentElement.lang = language === "en" ? "en" : "zh-CN";
    localStorage.setItem(languageStorageKey, language);
    void invoke("set_tray_language", { language }).catch(console.error);
  }, [language]);
  return <ThemeProvider value={{ theme, setTheme }}><LanguageProvider value={language}><AppContent language={language} setLanguage={setLanguage} /></LanguageProvider></ThemeProvider>;
}

type Page = "home" | "settings" | "interfaces" | "diagnostics" | "device" | "peer" | "about";
function AppContent({ language, setLanguage }: { language: Language; setLanguage: (language: Language) => void }) {
  const { theme, setTheme } = useTheme();
  const [peer, setPeer] = useState<Peer>();
  useEffect(() => {
    let active = true;
    void invoke<Peer | null>("cached_peer_profile").then(profile => {
      if (active && profile?.pin) setPeer(profile);
    }).catch(() => {});
    return () => { active = false; };
  }, []);
  const [manualInterface, setManualInterface] = useState(""); const [interfaceInput, setInterfaceInput] = useState(""); const [interfaces, setInterfaces] = useState<string[]>([]); const [refreshKey, setRefreshKey] = useState(0); const [interfaceError, setInterfaceError] = useState(""); const [link, setLink] = useState<UsbLink | null>(); const [linkFailed, setLinkFailed] = useState(false); const [resetting, setResetting] = useState(false); const [resetMessage, setResetMessage] = useState(""); const [device, setDevice] = useState<DeviceStatus>(); const [failed, setFailed] = useState(false); const [page, setPage] = useState<Page>("home"); const [collapsed, setCollapsed] = useState(false);
  const [autostart, setAutostart] = useState(false); const [autostartError, setAutostartError] = useState(""); const [autostartSaving, setAutostartSaving] = useState(false);
  useEffect(() => { void invoke<boolean>("autostart_enabled").then(setAutostart).catch((error) => setAutostartError(String(error))); }, []);
  async function updateAutostart(enabled: boolean) {
    setAutostartSaving(true); setAutostartError("");
    try { setAutostart(await invoke<boolean>("set_autostart_enabled", { enabled })); }
    catch (error) { setAutostartError(String(error)); }
    finally { setAutostartSaving(false); }
  }
  const [closeToTray, setCloseToTray] = useState(true); const [closeToTraySaving, setCloseToTraySaving] = useState(false); const [closeToTrayError, setCloseToTrayError] = useState("");
  useEffect(() => { void invoke<boolean>("close_to_tray_enabled").then(setCloseToTray).catch((error) => setCloseToTrayError(String(error))); }, []);
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen("tray-open-connection", () => setPage("home")).then((stop) => {
      if (cancelled) stop(); else unlisten = stop;
    });
    return () => { cancelled = true; unlisten?.(); };
  }, []);
  const [trayWarning, setTrayWarning] = useState("");
  useEffect(() => {
    const subscription = listen<string>("tray-warning", ({ payload }) => setTrayWarning(payload));
    return () => { void subscription.then(unlisten => unlisten()).catch(console.error); };
  }, []);
  async function updateCloseToTray(enabled: boolean) {
    setCloseToTrayError(""); setCloseToTraySaving(true);
    try { setCloseToTray(await invoke<boolean>("set_close_to_tray_enabled", { enabled })); }
    catch (error) { setCloseToTrayError(String(error)); }
    finally { setCloseToTraySaving(false); }
  }
  const interfaceName = manualInterface || link?.interface || "";
  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const links = await invoke<UsbLink[]>("usb_links");
        if (!active) return;
        setInterfaces(links.map(link => link.interface));
        const selected = await resolveUsbLink(links, manualInterface, link,
          () => invoke<[string, number] | null>("trusted_apple_link"));
        if (!active) return;
        setLink(selected);
        setLinkFailed(false);
        setInterfaceError("");
      } catch (reason) {
        if (active) { setLinkFailed(true); setInterfaceError(String(reason)); }
      } finally {
        if (active) timer = setTimeout(refresh, 2500);
      }
    }
    void refresh();
    return () => { active = false; clearTimeout(timer); };
  }, [manualInterface, refreshKey, link?.interface, link?.tapIndex]);
  useEffect(() => { let active = true; invoke<DeviceStatus>("device_status").then((status) => { if (active) setDevice(status); }, () => { if (active) setFailed(true); }); return () => { active = false; }; }, []);
  function chooseInterface(name: string) { setManualInterface(name); setInterfaceInput(name); setLink(undefined); setLinkFailed(false); setResetMessage(""); setPeer(undefined); void invoke("clear_cached_peer_profile").catch(() => {}); setRefreshKey((key) => key + 1); }
  async function restoreNetwork() { setResetting(true); setResetMessage(""); try { await invoke("linux_network_mode", { interface: interfaceName, mode: "restore" }); setResetMessage("已请求恢复 Linekin 管理前的 USB 网络配置。"); } catch (reason) { setResetMessage(`恢复原配置失败：${String(reason)}`); } finally { setResetting(false); } }
  const addresses = !linkFailed && link?.active && link.interface === interfaceName ? link.addresses : [];
  const [baselineError, setBaselineError] = useState("");
  const baselineQueue = useRef<Promise<void>>(Promise.resolve());
  const selectedTap = link?.userspaceTap && link.interface === interfaceName ? link : null;
  const tapIndex = selectedTap?.tapIndex ?? null;
  const tapName = selectedTap?.interface ?? null;
  const tapReady = Boolean(selectedTap && linkLocalV6(selectedTap.addresses));
  // The TLS profile is exchanged once. Let NetworkManager finish configuring
  // this TAP generation before discovery starts, even on a cold launch.
  const tapGeneration = tapReady ? `${tapName}/${tapIndex}` : null;
  const [configuredTap, setConfiguredTap] = useState<string | null>(null);
  const pairingAddresses = tapGeneration && configuredTap !== tapGeneration && !localIPv4(addresses)
    ? [] : addresses;
  const selectionPending = link === undefined || linkFailed || Boolean(tapName && !tapReady);
  useEffect(() => {
    if (!tapGeneration) setConfiguredTap(null);
    if (selectionPending) return;
    let current = true;
    baselineQueue.current = baselineQueue.current.then(async () => {
      if (!current) return;
      try {
        await invoke("linux_tap_baseline", { interface: tapName, index: tapIndex });
        if (current) setBaselineError("");
      } catch (error) {
        if (current) setBaselineError(`直连 IPv4 自动配置失败：${String(error)}`);
      } finally {
        // IPv6-only pairing still works if the baseline was declined or failed.
        if (current) setConfiguredTap(tapGeneration);
      }
    });
    return () => { current = false; };
  }, [tapName, tapIndex, tapGeneration, selectionPending, refreshKey]);
  const home = page === "home";
  const inSettings = ["settings", "interfaces", "diagnostics", "about"].includes(page);
  const [diagnostics, setDiagnostics] = useState<SharingStatus>();
  const [discoveredOn, setDiscoveredOn] = useState("");
  const discoveryScope = link?.active && !linkFailed ? `${interfaceName}/${link.tapIndex ?? ""}/${linkLocalV6(addresses) ?? ""}` : "";
  useEffect(() => {
    setDiscoveredOn("");
    if (!discoveryScope) return;
    let active = true;
    const subscription = listen<ConnectionStageEvent>("connection-stage", ({ payload }) => {
      if (!active || payload.interface !== interfaceName) return;
      if (payload.stage === "peer_discovered" && payload.outcome === "succeeded") setDiscoveredOn(discoveryScope);
      if (payload.stage === "discovery_started" && payload.message === "candidate_count=0") setDiscoveredOn("");
    });
    return () => { active = false; void subscription.then(stop => stop()).catch(console.error); };
  }, [interfaceName, discoveryScope]);
  const liveDiscovery = Boolean(discoveryScope && discoveredOn === discoveryScope);
  const [diagnosticError, setDiagnosticError] = useState("");
  const liveSecure = Boolean(!diagnosticError && discoveryScope && diagnostics?.connected && diagnostics.interface === interfaceName);
  useEffect(() => {
    if (page !== "diagnostics") return;
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    setDiagnostics(undefined);
    setDiagnosticError("");
    async function refresh() {
      try {
        const status = await invoke<SharingStatus>("sharing_status");
        if (active) { setDiagnostics(status); setDiagnosticError(""); }
      } catch (error) {
        if (active) { setDiagnostics(undefined); setDiagnosticError(String(error)); }
      } finally {
        if (active) timer = setTimeout(refresh, 2500);
      }
    }
    void refresh();
    return () => { active = false; clearTimeout(timer); };
  }, [page, interfaceName]);
  const workspace = useRef<HTMLElement>(null);
  useLayoutEffect(() => { workspace.current?.scrollTo(0, 0); }, [page]);
  return <Localize><><WindowChrome /><main className={`desk ${collapsed ? "collapsed" : ""}`}>
    <aside className="sidebar" aria-label="导航">
      <div className="brandline">
        <button className="brand nav-button" title="连接" aria-label="连接" aria-current={home ? "page" : undefined} onClick={() => setPage("home")}>
          <img className="brand-logo" src={brandLogo} alt="" />
          <span className="brand-copy"><strong>Linekin</strong><small>连接</small></span>
        </button>
        <button className="tool sidebar-toggle" aria-expanded={!collapsed} aria-label={collapsed ? "展开设备侧栏" : "收起设备侧栏"} onClick={() => setCollapsed(!collapsed)}>
          <svg className="ic" viewBox="0 0 24 24" aria-hidden="true"><rect x="2.5" y="4" width="19" height="16" rx="3"/><path d="M9 4v16"/><path className="toggle-arrow" d="m16 9-3 3 3 3" /></svg>
        </button>
      </div>
      <p className="sectionname">设备</p>
      <nav className="device-list" aria-label="设备">
        <button className={`peer nav-button ${page === "device" ? "active" : ""}`} aria-label="本机详情" aria-current={page === "device" ? "page" : undefined} title="本机详情" onClick={() => setPage("device")}>
          <span className="devicon">{<SystemMark os={device?.os ?? ""} distroId={device?.distroId} distroLike={device?.distroLike} />}</span><span className="device-meta"><b>{device?.hostname ?? "本机"}</b><small>{device ? `${platforms[device.os] ?? device.os} · ${device.architecture}` : failed ? "设备信息不可用" : "读取设备信息…"}</small><small>{localIPv4(addresses) || addresses[0]?.split("/")[0]}</small></span>
        </button>
        <button className={`peer nav-button ${page === "peer" ? "active" : ""}`} title={peer ? "对端详情" : "设备连接"} aria-label={peer ? "对端详情" : "设备连接"} onClick={() => setPage(peer ? "peer" : "home")}>
          <span className="devicon">{<SystemMark os={peer?.platform ?? ""} distroId={peer?.details?.distroId} distroLike={peer?.details?.distroLike} />}</span><span className="device-meta"><b>{peer?.name ?? "对端设备"}</b><small>{peer ? `${platforms[peer.platform] || peer.platform || "USB"} · ${peerIP(peer)}` : "等待连接"}</small></span>
        </button>
      </nav>
      <div className="context"><span className={`status ${link?.active ? "online" : "offline"}`}></span><span>{link?.active ? "USB 已连接" : "USB 未连接"}</span></div>
      <button className="prefs" aria-label="设置" aria-current={inSettings ? "page" : undefined} title="设置" onClick={() => setPage("settings")}>{icon("settings")}<span>设置</span></button>
    </aside>
    <section className="workspace" ref={workspace}>
      {trayWarning && <div className="notice" role="alert">{trayWarning} <button type="button" onClick={() => setTrayWarning("")}>知道了</button></div>}
      {page === "peer" && <div className="nav-page"><SystemDetails peerData={peer?.details ?? null} /></div>}
      {page === "device" && <div className="nav-page"><SystemDetails /></div>}
      <div className="nav-page" hidden={page !== "settings"}>
        <header className="page-heading"><p>Linekin / 偏好设置</p><h1>设置</h1></header>
        <div className="settings-menu">
          <button onClick={() => setPage("interfaces")}><span><b>连接与接口</b><small>选择 USB 网卡与连接方式</small></span><span aria-hidden="true">›</span></button>
          <button onClick={() => setPage("diagnostics")}><span><b>连接诊断</b><small>查看链路、设备地址与共享状态</small></span><span aria-hidden="true">›</span></button>
        </div>
        <div className="tray-preference">
          <label><span><b>语言 / Language</b><small>选择界面语言</small></span>
            <select aria-label="语言 / Language" value={language} onChange={(event) => setLanguage(event.target.value as Language)}><option value="zh">中文</option><option value="en">English</option></select>
          </label>
        </div>
        <div className="tray-preference">
          <label><span><b>外观主题</b><small>跟随系统、浅色或深色</small></span>
            <select aria-label="外观主题" value={theme} onChange={(event) => setTheme(event.target.value as ThemePreference)}><option value="system">跟随系统</option><option value="light">浅色</option><option value="dark">深色</option></select>
          </label>
        </div>
        <div className="tray-preference">
          <label><span><b>开机自启</b><small>登录桌面后自动启动 Linekin</small></span>
            <input type="checkbox" checked={autostart} disabled={autostartSaving} onChange={(event) => void updateAutostart(event.target.checked)} />
          </label>
          {autostartError && <p className="notice" role="alert">开机自启设置失败：{autostartError}</p>}
        </div>
        {(device?.os === "linux" || device?.os === "macos") && <div className="tray-preference">
          <label><span><b>关闭窗口时隐藏到后台</b><small>关闭窗口后 Linekin 继续运行，可从{device?.os === "macos" ? "顶部菜单栏" : "系统托盘"}恢复或退出。</small></span>
            <input type="checkbox" checked={closeToTray} disabled={closeToTraySaving} onChange={(event) => void updateCloseToTray(event.target.checked)} />
          </label>
          {closeToTrayError && <p className="notice" role="alert">托盘设置保存失败：{closeToTrayError}</p>}
        </div>}
        <div className="settings-menu">
          <button onClick={() => setPage("about")}><span><b>关于</b><small>版本与应用信息</small></span><span aria-hidden="true">›</span></button>
        </div>
      </div>
      {page === "diagnostics" && <div className="nav-page">
        <button className="act" onClick={() => setPage("settings")}>‹ 返回设置</button>
        <header className="page-heading"><h1>连接诊断</h1></header>
        <div className="diag-columns">
          <section className="diag-card"><h2>连接进度</h2>
            <ol className="diag-steps">
              <li data-ready={Boolean(!linkFailed && link?.active)}><b>USB 链路</b><span>{linkFailed ? "读取失败" : link?.active ? "USB 链路已就绪" : "等待 USB 链路"}</span></li>
              <li data-ready={Boolean(liveDiscovery || liveSecure)}><b>设备发现</b><span>{liveDiscovery || liveSecure ? "已发现 USB 对端" : link?.active && !linkFailed ? "正在自动发现对端" : "等待 USB 链路"}</span></li>
              <li data-ready={liveSecure}><b>共享 TLS 通道</b><span>{diagnosticError ? "读取失败" : liveSecure ? "共享 TLS 通道已连接" : link?.active && !linkFailed && diagnostics?.interface === interfaceName && (diagnostics?.connectionAttempts ?? 0) > 1 ? "共享 TLS 重连中" : "共享通道未连接"}</span></li>
            </ol>
          </section>
          <section className="diag-card"><h2>接口信息</h2>
        <dl className="diagnostic-list">
          <dt>USB 接口</dt><dd>{interfaceName || "未选择"}</dd>
          <dt>链路后端</dt><dd>{!link || linkFailed ? "未确定" : backendLabel(link)}</dd>
          {device?.os === "linux" && <><dt>NetworkManager</dt><dd>{link?.nmManaged === false ? "未托管：可直连配对；供网前请让管理员显式启用此接口。" : link?.nmManaged ? "已托管" : "未知"}</dd></>}
          <dt>链路状态</dt><dd>{linkFailed ? "读取失败" : link?.active === true ? "已激活" : link?.active === false ? "未激活" : "未确定"}</dd>
          <dt>本机 IPv4</dt><dd>{localIPv4(addresses) || "暂无地址"}</dd>
          <dt>对端 IPv4</dt><dd>{diagnostics?.connected ? diagnostics.peerProfile?.details.usbIpv4 || "暂无地址" : "—"}</dd>
          <dt>安全连接</dt><dd>{diagnosticError ? "读取失败" : !diagnostics ? "读取中…" : diagnostics.connected ? "已建立" : "未建立"}</dd>
          <dt>供网状态</dt><dd>{!diagnostics?.connected ? "—" : {direct: "仅 USB 直连", localShares: "本机供网", peerShares: "对端供网"}[diagnostics.mode]}</dd>
        </dl>
          </section>
        </div>
        {baselineError && <button className="act" type="button" onClick={() => { setBaselineError(""); setRefreshKey(key => key + 1); }}>重试直连 IPv4 配置</button>}
        {[baselineError, interfaceError, diagnosticError, diagnostics?.lastError, diagnostics?.rollbackError].filter(Boolean).map((error, index) => <p key={index} className="notice" role="status">{error}</p>)}
      </div>}
      <div className="nav-page" hidden={page !== "interfaces"}>
        <button className="act" onClick={() => setPage("settings")}>‹ 返回设置</button>
        <header className="page-heading"><h1>连接与接口</h1></header>
        <section id="usb-settings" className="focus usb-settings" aria-label="USB 接口设置"><div className="head"><div><h2>USB 网络接口</h2><p className="context">自动发现或手动指定连接对端的接口。</p></div><span className={`status ${link?.active ? "online" : "offline"}`}>{linkFailed ? "读取失败" : link?.active ? "已连接" : "等待连接"}</span></div>
      {linkFailed ? <p className="notice" role="alert">无法读取 USB 接口：{interfaceError}</p> : link === null ? <p>{manualInterface ? "未找到选定的 USB 接口。" : interfaces.length > 1 ? "检测到多个 USB 接口，请选择用于连接对端的接口。" : "等待 USB 网卡，请检查直连线和驱动。"}</p> : link ? <p className="context">{link.interface} · {link.active === null ? "状态未知" : link.active ? "链路已激活" : "链路未激活"} {link.active && link.addresses.length ? `· ${link.addresses.join(" · ")}` : ""}</p> : <p>正在读取接口状态…</p>}
      <form className="usb-form" onSubmit={(event) => { event.preventDefault(); const name = interfaceInput.trim(); if (!resetting && name) chooseInterface(name); }}><label>网络接口 <input value={interfaceInput} onChange={(event) => setInterfaceInput(event.target.value)} disabled={resetting} placeholder="自动检测" /></label><button className="act" type="button" disabled={resetting} onClick={() => chooseInterface("")}>自动查找</button><button className="act" type="submit" disabled={resetting || !interfaceInput.trim()}>应用</button></form>
      {interfaces.length > 0 && <div className="choices" aria-label="可用 USB 网卡">{interfaces.map((name) => <button className="act" key={name} type="button" disabled={resetting} onClick={() => chooseInterface(name)}>{name}</button>)}</div>}{device?.os === "linux" && <button className="act" type="button" disabled={resetting || !link || linkFailed} onClick={() => void restoreNetwork()}>恢复原配置</button>}{resetMessage && <p role="status" className="notice">{resetMessage}</p>}
    </section>
    </div>
    {page === "about" && <AboutPage logo={brandLogo} version={device?.version} platform={device && `${platforms[device.os] ?? device.os} · ${device.architecture}`} onBack={() => setPage("settings")} />}
    <div className="nav-page" hidden={!home}>
      <header className="page-heading head"><div><p>Linekin / 主菜单</p><h1>连接</h1></div><button className="tool" aria-label="刷新连接状态" onClick={() => setRefreshKey(key => key + 1)}>{icon("refresh")}</button></header>
      {!manualInterface && link === null && interfaces.length > 1 && <p className="notice" role="status">检测到多个 USB 接口，无法确定对端所在链路。<button className="act" onClick={() => setPage("interfaces")}>选择连接接口</button></p>}
      <section className="focus pairing-panel" aria-label="设备配对"><div className="head"><h2>设备与配对</h2><span className={`status ${peer ? "online" : "offline"}`}>{peer ? "可信设备" : "自动发现"}</span></div><PairingForm device={device} key={`${interfaceName}:${linkLocalV6(pairingAddresses) ?? "offline"}`} addresses={pairingAddresses} interfaceName={interfaceName} peer={peer} setPeer={setPeer} /></section>
    </div><footer className="foot"><span>Linekin · USB 设备连接</span><span>{device ? <>{translate("版本", language)} {device.version}</> : ""}</span></footer></section></main></></Localize>;
}
const sprite = <svg aria-hidden="true" style={{ position: "absolute", width: 0, height: 0 }}><symbol id="computer" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="13" rx="2"/><path d="M2 20h20M8 17l-1 3m9-3 1 3"/></symbol><symbol id="computer" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="13" rx="2"/><path d="M2 20h20M8 17l-1 3m9-3 1 3"/></symbol><symbol id="collapse" viewBox="0 0 24 24"><path d="M9 4v16M15 8l-4 4 4 4"/></symbol><symbol id="mac" viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="13" rx="2"/><path d="M2 20h20M8 17l-1 3m9-3 1 3"/></symbol><symbol id="linux" viewBox="0 0 24 24"><rect x="4" y="3" width="16" height="18" rx="3"/><path d="M9 8h6m-6 4h6m-6 4h3"/></symbol><symbol id="usb" viewBox="0 0 24 24"><path d="M12 21V4m0 0L8 8m4-4 4 4m-4 5h5l2 2m-7-2H8l-2 2"/><circle cx="6" cy="17" r="2"/><path d="M18 15v4"/></symbol><symbol id="settings" viewBox="0 0 24 24"><circle cx="12" cy="12" r="3"/><path d="M19 13.5a7 7 0 0 0 0-3l2-1.5-2-3.5-2.3 1a7 7 0 0 0-2.6-1.5L13.7 3h-3.4l-.4 2a7 7 0 0 0-2.6 1.5L5 5.5 3 9l2 1.5a7 7 0 0 0 0 3L3 15l2 3.5 2.3-1a7 7 0 0 0 2.6 1.5l.4 2h3.4l.4-2a7 7 0 0 0 2.6-1.5l2.3 1 2-3.5z"/></symbol><symbol id="refresh" viewBox="0 0 24 24"><path d="M20 7v5h-5M4 17v-5h5"/><path d="M5.5 9a7 7 0 0 1 11.8-2L20 12M4 12l2.7 5a7 7 0 0 0 11.8-2"/></symbol></svg>;
createRoot(document.getElementById("root")!).render(<StrictMode>{sprite}<App /></StrictMode>);
