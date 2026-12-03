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

function App() {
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
