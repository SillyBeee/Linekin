import test from 'node:test';
import assert from 'node:assert/strict';
import { backendLabel, canReconnect, liveSharingStatus, resolveUsbLink, selectUsbLink } from '../src/usbLink.ts';

const native = { interface: 'usb0', userspaceTap: false, active: true, addresses: ['fe80::1/64'] };
const tap = { ...native, interface: 'lk-ncm0', userspaceTap: true };
const second = { ...tap, interface: 'lk-ncm2' };

test('userspace wins a fresh selection without preempting either active backend', () => {
  assert.equal(selectUsbLink([tap, native]), tap);
  assert.equal(selectUsbLink([tap, native], native.interface), native);
  assert.equal(selectUsbLink([tap, native], tap.interface), tap);
  assert.equal(selectUsbLink([{ ...tap, addresses: [] }, native]), native);
});
test('only usable links compete; no arbitrary choice of equivalent candidates', () => {
  assert.equal(selectUsbLink([{ ...native, active: false }, tap]), tap);
  assert.equal(selectUsbLink([tap, second]), null);
  assert.equal(selectUsbLink([tap, second], second.interface), second);
  assert.equal(selectUsbLink([native, { ...native, interface: 'usb1' }, tap]), tap);
  assert.equal(selectUsbLink([native, tap, second]), null);
});

test('backend labels distinguish bulk and NCM even when both use TAP', () => {
  assert.match(backendLabel({ ...tap, backend: 'UsbBulk' }), /Bulk/);
  assert.match(backendLabel({ ...tap, backend: 'AppleNcm' }), /Apple CDC-NCM/);
  assert.match(backendLabel({ ...native, backend: 'NcmGadget' }), /Gadget/);
  assert.match(backendLabel({ ...native, backend: 'Native' }), /原生/);
  assert.doesNotMatch(backendLabel(tap), /NCM/);
});

test('only a matching Apple TAP generation can break a tie', async () => {
  const links = [tap, second].map((l,i) => ({...l, backend:'AppleNcm', tapIndex:i+7}));
  const resolve = hint => resolveUsbLink(links, '', null, async () => hint);
  assert.equal(await resolve(['lk-ncm2', 8]), links[1]);
  assert.equal(await resolve(['lk-ncm2', 7]), null);
  assert.equal(await resolve(null), null);
  let calls = 0;
  const probe = async () => { calls++; return ['lk-ncm2',8]; };
  assert.equal(await resolveUsbLink(links, 'lk-ncm0', null, probe), links[0]);
  assert.equal(await resolveUsbLink(links, '', links[0], probe), links[0]);
  assert.equal(await resolveUsbLink([links[0], {...links[1],backend:'UsbBulk'}], '', null, probe), null);
  assert.equal(calls, 0);
});

test('a fresh discovery can replace an idle disconnected session only for the same trusted peer', () => {
  const stopped = { connected: false, disconnected: true, interface: 'en3', peerPin: 'known',
    mode: 'direct', request: null, restoring: false, rollbackError: null };
  const eligible = (change, count = 1) => canReconnect({...stopped, ...change}, 'en3', 'known', count);
  assert.equal(eligible({}), true);
  assert.equal(eligible({}, 2), false);
  for (const change of [{connected:true}, {reconnecting:true}, {interface:'en4'}, {peerPin:'other'},
    {mode:'localShares'}, {request:{}}, {restoring:true}, {rollbackError:'pending'}]) {
    assert.equal(eligible(change), false);
  }
});

test('a stale TLS snapshot cannot enable sharing after unplug or an interface switch', () => {
  const snapshot = { connected: true, interface: 'en3', restoring: true };
  for (const args of [['en3', undefined, ''], ['en4', 'fe80::1', ''], ['en3', 'fe80::1', 'failed']]) {
    assert.deepEqual(liveSharingStatus(snapshot, ...args), { ...snapshot, connected: false, disconnected: true });
  }
  assert.equal(liveSharingStatus(snapshot, 'en3', 'fe80::1', ''), snapshot);
});
