import test from 'node:test';
import assert from 'node:assert/strict';
import { selectUsbLink } from '../src/usbLink.ts';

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
