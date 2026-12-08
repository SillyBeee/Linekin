export type UsbLink = { interface: string; userspaceTap: boolean; tapIndex: number | null; nmManaged: boolean | null; active: boolean | null; addresses: string[] };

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
