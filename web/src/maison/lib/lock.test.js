import test from 'node:test';
import assert from 'node:assert/strict';
import { confirms, lockOrders, lockReading } from './lock.js';
import { lockPoint } from './capabilities.js';

const point = (key, kind, write = false, semantic = 'other') => ({ key, kind, access: { read: true, write }, semantic });
const enumeration = (...values) => ({ type: 'enum', values });
const binary = { type: 'binary' };
const lock = (...points) => ({ id: 'fixture:lock', points });

const NUKI = lock(
  point('locked', binary, true, 'lock'),
  point('lock_state', enumeration('locked', 'unlocking', 'unlocked', 'locking', 'unlatched', 'motor_blocked')),
  point('control', enumeration('unlock_then_lock'), true, 'control'),
);
const LATCH = lock(NUKI.points[0], NUKI.points[1], point('control', enumeration('unlock_then_lock', 'open_door', 'open_door_then_lock'), true, 'control'));
const ZIGBEE = lock(point('state', binary, true, 'lock'), point('lock_state', enumeration('not_fully_locked', 'locked', 'unlocked', 'unknown')));
const MATTER = lock(point('locked', binary, false, 'lock'), point('control', enumeration('lock', 'unlock'), true, 'control'));

const says = (device, values) => lockReading(device, (key) => values[key] ?? null);

test('a house lock is known by its bolt, a car is not one', () => {
  assert.equal(lockPoint(NUKI).key, 'locked');
  assert.equal(lockPoint(ZIGBEE).key, 'state');
  assert.equal(lockPoint(lock(point('doors_locked', binary, false, 'lock'))), null);
  // A plug's child lock locks its button.
  assert.equal(lockPoint(lock(point('child_lock', binary, true, 'config'))), null);
  assert.equal(lockPoint(null), null);
});

test('a lock says its finer state when it has one, else its bolt', () => {
  assert.deepEqual(says(NUKI, { locked: true, lock_state: 'locked' }), { word: 'locked', moving: false, icon: 'lock', tone: 'good' });
  assert.equal(says(NUKI, { locked: false, lock_state: 'unlocking' }).moving, true);
  assert.equal(says(NUKI, { locked: null, lock_state: 'motor_blocked' }).tone, 'alert');
  assert.equal(says(MATTER, { locked: false }).word, 'unlocked');
  assert.equal(says(MATTER, {}).word, 'unknown');
  // A word this version does not know falls back to the bolt, never to nothing.
  assert.equal(says(NUKI, { locked: true, lock_state: 'dancing' }).word, 'locked');
  assert.equal(says(ZIGBEE, { state: false, lock_state: 'unknown' }).word, 'unlocked');
  assert.equal(says(NUKI, { locked: false, lock_state: 'toString' }).word, 'unlocked');
});

test('a lock is shown locked only when nothing it says denies it', () => {
  assert.equal(says(ZIGBEE, { state: false, lock_state: 'locked' }).word, 'unlocked');
  assert.equal(says(ZIGBEE, { state: true, lock_state: 'unlocked' }).word, 'unlocked');
  assert.equal(says(ZIGBEE, { state: true, lock_state: 'not_fully_locked' }).word, 'not_fully_locked');
});

test('the orders are those the lock takes, and only those', () => {
  assert.deepEqual(lockOrders(NUKI), { lock: { key: 'locked', value: true }, unlock: { key: 'locked', value: false }, open: null });
  assert.deepEqual(lockOrders(LATCH).open, { key: 'control', value: 'open_door' });
  assert.deepEqual(lockOrders(ZIGBEE), { lock: { key: 'state', value: true }, unlock: { key: 'state', value: false }, open: null });
  // Matter's bolt is read only: its orders are words.
  assert.deepEqual(lockOrders(MATTER), { lock: { key: 'control', value: 'lock' }, unlock: { key: 'control', value: 'unlock' }, open: null });
  assert.deepEqual(lockOrders(lock(point('locked', binary, false, 'lock'))), { lock: null, unlock: null, open: null });
  // Words that can only be read are no orders.
  const told = lock(point('locked', binary, false, 'lock'), point('control', enumeration('lock', 'unlock', 'open_door'), false, 'control'));
  assert.deepEqual(lockOrders(told), { lock: null, unlock: null, open: null });
  assert.deepEqual(lockOrders(null), { lock: null, unlock: null, open: null });
});

test('an order is confirmed by the lock, not while its bolt still moves', () => {
  const at = (word) => ({ word });
  assert.ok(confirms('lock', at('locked')));
  assert.ok(!confirms('lock', at('locking')));
  assert.ok(!confirms('lock', at('unlocked')));
  assert.ok(confirms('unlock', at('unlocked')));
  assert.ok(!confirms('unlock', at('unlocking')));
  assert.ok(!confirms('unlock', at('locked')));
  assert.ok(!confirms('unlock', at('motor_blocked')));
  assert.ok(confirms('open', at('unlatched')));
  assert.ok(!confirms('open', at('locked')));
  assert.ok(!confirms('open', at('unknown')));
});
