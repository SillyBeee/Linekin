import { getCurrentWindow } from "@tauri-apps/api/window";
import { useState } from "react";
import { Localize, translate, useLanguage } from "./i18n";
import "./window-chrome.css";

const edges = ["North", "South", "East", "West", "NorthEast", "NorthWest", "SouthEast", "SouthWest"] as const;

export default function WindowChrome() {
  const language = useLanguage();
  const [error, setError] = useState("");
  const run = async (action: () => Promise<void>) => {
    try {
      setError("");
      await action();
    } catch (reason) {
      setError(String(reason));
    }
  };

  if (navigator.platform.startsWith("Mac")) {
    return <div className="mac-titlebar-drag" data-tauri-drag-region />;
  }

  return <Localize><header className="window-chrome" aria-label="窗口控制">
    <div className="window-controls">
      <button className="window-close" title="关闭窗口" aria-label="关闭窗口" onClick={() => void run(() => getCurrentWindow().close())}><span>×</span></button>
      <button className="window-minimize" title="最小化" aria-label="最小化" onClick={() => void run(() => getCurrentWindow().minimize())}><span>−</span></button>
      <button className="window-zoom" title="最大化或还原" aria-label="最大化或还原" onClick={() => void run(() => getCurrentWindow().toggleMaximize())}><span>↗</span></button>
    </div>
    <div className="window-drag" onMouseDown={event => {
      if (event.button !== 0) return;
      event.preventDefault();
      void run(() => event.detail === 2 ? getCurrentWindow().toggleMaximize() : getCurrentWindow().startDragging());
    }} />
    {error && <small className="window-error" role="alert">{translate("窗口操作失败：", language)}{error}</small>}
    {edges.map(edge => <div key={edge} aria-hidden="true" className="window-edge" data-edge={edge} onPointerDown={event => {
      if (event.button !== 0) return;
      event.preventDefault();
      void run(() => getCurrentWindow().startResizeDragging(edge));
    }} />)}
  </header></Localize>;
}
