import { Localize } from "./i18n";
import "./AboutPage.css";

type AboutPageProps = {
  logo: string;
  version?: string;
  platform?: string;
  onBack: () => void;
};

export default function AboutPage({ logo, version, platform, onBack }: AboutPageProps) {
  return (
    <Localize>
      <div className="nav-page lk-about">
        <button type="button" className="act" onClick={onBack}>‹ 返回设置</button>
        <h1>关于</h1>
        <section className="lk-about-brand" aria-label="应用信息">
          <img src={logo} alt="" width="96" height="96" />
          <h2>Linekin</h2>
          <p>通过 USB 直连两台电脑，配对设备并选择供网方向。</p>
        </section>
        <dl className="lk-about-meta">
          <div><dt>版本</dt><dd>{version ?? "读取中…"}</dd></div>
          <div><dt>平台</dt><dd>{platform ?? "读取中…"}</dd></div>
        </dl>
      </div>
    </Localize>
  );
}
