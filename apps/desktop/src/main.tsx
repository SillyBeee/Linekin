import { invoke } from "@tauri-apps/api/core";
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";

type DeviceStatus = {
  hostname: string | null;
  os: string;
  architecture: string;
  version: string;
  connection: "disconnected" | "pairing" | "paired";
};

const platforms: Record<string, string> = { macos: "macOS", windows: "Windows", linux: "Linux" };
const connectionLabels = { disconnected: "未连接", pairing: "正在配对", paired: "已配对" };

type UsbLink = { interface: string; active: boolean | null; addresses: string[] };

function App() {
  const [link, setLink] = useState<UsbLink | null>();
  const [linkFailed, setLinkFailed] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [resetMessage, setResetMessage] = useState("");

  async function resetDhcp() {
    setResetting(true);
    setResetMessage("");
    try {
      await invoke("reset_usb_dhcp");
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
        const status = await invoke<UsbLink | null>("usb_link");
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
  }, []);
  const [device, setDevice] = useState<DeviceStatus>();
  const [failed, setFailed] = useState(false);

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
        {linkFailed ? <p>无法读取接口状态</p> : link === null ? <p>此平台的接口检测待接入</p> : link ? (
          <>
            <p>{link.interface} · {link.active === null ? "状态未知" : link.active ? "链路已激活" : "链路未激活"}</p>
            {link.active && <p>{link.addresses.join(" · ") || "尚无 IP 地址"}</p>}
          </>
        ) : <p>正在读取接口状态…</p>}
        {link?.active && !linkFailed && (
          <>
            <button type="button" disabled={resetting} onClick={() => void resetDhcp()}>
              {resetting ? "正在重置…" : "重置 USB DHCP"}
            </button>
            <p>清除 USB 接口旧租约并重新请求地址，需要 macOS 管理员授权。</p>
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
          <p>{device ? connectionLabels[device.connection] : "连接状态待获取"}</p>
        </section>
      </div>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><App /></StrictMode>);
