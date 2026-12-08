import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { Localize, translate, useLanguage } from "./i18n";
import SystemMark from "./SystemMark";
import "./details.css";

export type SystemDetailsData = {
  usbIpv4?: string | null;
  distroId?: string | null;
  distroLike?: string[];
  gpus?: string[];
  hostname: string | null;
  os: string;
  osVersion: string | null;
  kernel: string | null;
  architecture: string;
  cpu: string | null;
  memory: { totalBytes: number | null; availableBytes: number | null };
  disks: Array<{ mount: string; totalBytes: number | null; availableBytes: number | null }>;
};

const labels: Record<string, string> = { macos: "macOS", windows: "Windows", linux: "Linux" };
const bytes = (n: number | null) => {
  if (n == null || !Number.isFinite(n) || n < 0) return "不可用";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = n, unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit++; }
  return `${value.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
};

export default function SystemDetails({ peerData }: { peerData?: SystemDetailsData | null }) {
  const language = useLanguage();
  const remote = peerData !== undefined;
  const [local, setDetails] = useState<SystemDetailsData | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    if (remote) return;
    let active = true;
    invoke<SystemDetailsData>("system_details").then((value) => { if (active) setDetails(value); }, (reason) => { if (active) setError(String(reason)); }).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [remote]);
  const details = remote ? peerData : local;

  return <Localize><main className="system-details" aria-labelledby="system-details-title">
    <header className="system-details-header"><p className="system-details-eyebrow">LINEKIN · SYSTEM</p><h1 id="system-details-title">系统详情</h1><p className="system-details-subtitle">{remote ? "对端运行环境与硬件概览" : "本机运行环境与硬件概览"}</p></header>
    {remote && !details && <p role="status">对端尚未提供系统详情。</p>}
    {!remote && loading && <p role="status">正在读取系统信息…</p>}
    {!remote && error && <p role="alert">{translate("读取部分系统详情失败：", language)}{error}</p>}
    {details && <>
      <section className="system-hero">
        <span className="system-mark" aria-hidden="true">
          <SystemMark os={details.os} distroId={details.distroId} distroLike={details.distroLike} />
        </span>
        <div><h2>{details.hostname || (remote ? "对端设备" : "本机")}</h2><p>{details.osVersion || labels[details.os] || details.os} · {details.architecture}</p></div>
      </section>
      <section className="system-grid" aria-label="系统信息">
        <article><span>操作系统</span><strong>{labels[details.os] ?? details.os}</strong><small>{details.osVersion ?? "版本不可用"}</small></article>
        <article><span>内核</span><strong>{details.kernel ?? "不可用"}</strong><small>{details.architecture}</small></article>
        <article><span>处理器</span><strong>{details.cpu ?? "不可用"}</strong><small>系统报告的处理器型号</small></article>
        <article><span>图形处理器</span><strong>{details.gpus?.join(" · ") || "不可用"}</strong></article>
        <article><span>内存</span><strong>{bytes(details.memory.totalBytes)}</strong><small>可用 {bytes(details.memory.availableBytes)}</small></article>
        <article aria-label="存储卷">
          <span>存储</span>
          {details.disks.length ? details.disks.map(disk => (
            <div key={disk.mount} className="storage-volume">
              <strong>{bytes(disk.totalBytes)}</strong>
              <small>{disk.mount} · 可用 {bytes(disk.availableBytes)}</small>
            </div>
          )) : <strong>不可用</strong>}
        </article>
      </section>
      <p className="system-details-note">信息由操作系统提供；因平台权限或系统版本不同，部分硬件详情可能不可用。</p>
    </>}
  </main></Localize>;
}
