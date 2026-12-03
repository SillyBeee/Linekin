import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./styles.css";

function App() {
  return (
    <main>
      <h1>Linekin</h1>
      <p>设备直连与网络共享</p>
      <div className="devices" aria-label="连接状态">
        <section><h2>本机</h2><p>直连功能待接入</p></section>
        <span aria-hidden="true">···</span>
        <section><h2>对端设备</h2><p>未连接</p></section>
      </div>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><App /></StrictMode>);
