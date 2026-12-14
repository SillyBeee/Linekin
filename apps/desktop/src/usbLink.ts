export type UsbBackend = 'Native' | 'AppleNcm' | 'NcmGadget' | 'UsbBulk';
export type UsbLink = { backend?: UsbBackend; interface: string; userspaceTap: boolean; tapIndex: number | null; nmManaged: boolean | null; active: boolean | null; addresses: string[] };

export function linkLocalV6(addresses: string[]) {
  return addresses.map(address => address.split('/')[0].split('%')[0]).find(address => /^fe[89ab][0-9a-f]:/i.test(address));
}

// Prefer the Linekin TAP for a fresh selection, but never switch away from a
// usable link while discovery, pairing or sharing may be using its scope ID.
export function selectUsbLink(links: (UsbLink | null)[], current?: string): UsbLink | null {
  const usable = links.filter((link): link is UsbLink => Boolean(link?.active && linkLocalV6(link.addresses)));
  const retained = usable.find(link => link.interface === current);
  if (retained) return retained;
  const taps = usable.filter(link => link.userspaceTap);
  const preferred = taps.length ? taps : usable;
  if (preferred.length === 1) return preferred[0];
  return links.length === 1 ? links[0] : null;
}

const backendLabels: Record<UsbBackend, string> = {
  Native: "原生 USB 网络接口",
  AppleNcm: "Apple CDC-NCM（TAP）",
  NcmGadget: "USB Gadget CDC-NCM",
  UsbBulk: "Linekin USB Bulk（TAP）",
};

export function backendLabel(link: UsbLink): string {
  return (link.backend && backendLabels[link.backend])
    || (link.userspaceTap ? "用户态 TAP" : "未确定");
}

// Probe only an unresolved pair. A stale response cannot select a replacement TAP.
export async function resolveUsbLink(
  links: UsbLink[], manual: string, current: UsbLink | null | undefined,
  probe: () => Promise<[string, number] | null>,
): Promise<UsbLink | null> {
  if (manual) return links.find(link => link.interface === manual) ?? null;
  const retained = links.find(link => link.interface === current?.interface && link.tapIndex === current?.tapIndex);
  const selected = selectUsbLink(links, retained?.interface);
  if (selected) return selected;
  const taps = links.filter(link => link.userspaceTap && link.active);
  if (taps.length !== 2 || !taps.every(link => link.backend === 'AppleNcm' && linkLocalV6(link.addresses))) return null;
  const hint = await probe().catch(() => null);
  return hint ? taps.find(link => link.interface === hint[0] && link.tapIndex === hint[1]) ?? null : null;
}

type ReconnectState = {
  connected: boolean; disconnected?: boolean; reconnecting?: boolean;
  mode: string; request: unknown; restoring: boolean; rollbackError: string | null;
  peerPin?: string | null; interface?: string | null;
};

export function canReconnect(status: ReconnectState, name: string, trustedPin: string, replies: number) {
  if (status.connected || status.reconnecting || status.mode !== 'direct' ||
      status.request || status.restoring || status.rollbackError) return false;
  if (!status.disconnected) return true;
  // Never replace a stopped peer with a different identity or interface.
  return replies === 1 && status.interface === name && status.peerPin === trustedPin;
}

// A cached TLS snapshot must not enable sharing on an absent or different link.
export function liveSharingStatus<T extends { connected: boolean; interface?: string | null; disconnected?: boolean }>(
  status: T, name: string, localV6: string | undefined, error: string,
): T {
  if (!status.connected || (localV6 && !error && status.interface === name)) return status;
  return { ...status, connected: false, disconnected: true };
}
