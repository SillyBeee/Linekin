import almalinux from "./assets/system/almalinux.svg";
import alpine from "./assets/system/alpine.svg";
import apple from "./assets/system/apple.svg";
import archlinux from "./assets/system/archlinux.svg";
import centos from "./assets/system/centos.svg";
import debian from "./assets/system/debian.svg";
import device from "./assets/system/device.svg";
import elementary from "./assets/system/elementary.svg";
import fedora from "./assets/system/fedora.svg";
import gentoo from "./assets/system/gentoo.svg";
import kalilinux from "./assets/system/kalilinux.svg";
import linux from "./assets/system/linux.svg";
import linuxmint from "./assets/system/linuxmint.svg";
import manjaro from "./assets/system/manjaro.svg";
import nixos from "./assets/system/nixos.svg";
import opensuse from "./assets/system/opensuse.svg";
import popos from "./assets/system/popos.svg";
import raspberrypi from "./assets/system/raspberrypi.svg";
import redhat from "./assets/system/redhat.svg";
import rockylinux from "./assets/system/rockylinux.svg";
import ubuntu from "./assets/system/ubuntu.svg";
import windows from "./assets/system/windows.svg";

const assets: Record<string, string> = {
  almalinux, alpine, apple, archlinux, centos, debian, device, elementary, fedora, gentoo, kalilinux, linux, linuxmint, manjaro, nixos, opensuse, popos, raspberrypi, redhat, rockylinux, ubuntu, windows
};
const aliases: Record<string,string> = {
  macos: "apple", darwin: "apple", arch: "archlinux", mint: "linuxmint", pop: "popos", kali: "kalilinux",
  "opensuse-tumbleweed": "opensuse", "opensuse-leap": "opensuse", suse: "opensuse", sles: "opensuse",
  rhel: "redhat", rocky: "rockylinux", raspbian: "raspberrypi", ol: "redhat",
};

export default function SystemMark({ os, distroId, distroLike = [] }: { os: string; distroId?: string | null; distroLike?: string[] }) {
  const candidates = os === "linux" ? [distroId, ...distroLike] : [os];
  const key = candidates.map(id => id?.toLowerCase()).map(id => id && (aliases[id] || id)).find(id => id && Object.prototype.hasOwnProperty.call(assets, id));
  return <img className="platform-mark" src={assets[key || "device"]} alt="" aria-hidden="true" />;
}
