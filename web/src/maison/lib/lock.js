// A lock as its tile shows it: what it says of itself, and the orders it
// takes. Pure, tested in lock.test.js.

import { enumChoice, lockPoint, pointOf } from './capabilities.js';

/** What a lock may say, and how the tile shows it: its icon, its tone, and
 *  whether the bolt is on its way. Each has its words, `commun.serrure.etat.*`. */
const STATES = {
  locked: { icon: 'lock', tone: 'good' },
  unlocked: { icon: 'lock-open', tone: 'warm' },
  unlatched: { icon: 'door-open', tone: 'warm' },
  unlocked_lock_n_go: { icon: 'lock-open', tone: 'warm' },
  not_fully_locked: { icon: 'lock-open', tone: 'warm' },
  locking: { icon: 'clock', tone: '', moving: true },
  unlocking: { icon: 'clock', tone: '', moving: true },
  unlatching: { icon: 'clock', tone: '', moving: true },
  starting: { icon: 'clock', tone: '', moving: true },
  uncalibrated: { icon: 'warning', tone: 'alert' },
  motor_blocked: { icon: 'warning', tone: 'alert' },
  wrong_entry_code: { icon: 'warning', tone: 'warm' },
  wrong_fingerprint: { icon: 'warning', tone: 'warm' },
  unknown: { icon: 'info', tone: '' },
};

/** What the lock says now. `read` gives a point's value (`null`: not known).
 *  The bolt (`true` = locked) and, when the lock has one, its finer state: it
 *  is shown locked only when nothing it says denies it. */
export function lockReading(device, read) {
  const bolt = lockPoint(device);
  const locked = bolt ? read(bolt.key) : null;
  const said = pointOf(device, 'lock_state') ? read('lock_state') : null;
  const plain = locked === true ? 'locked' : locked === false ? 'unlocked' : 'unknown';
  let word = Object.hasOwn(STATES, said ?? '') ? said : plain;
  if (word === 'unknown' || (word === 'locked' && locked === false)) word = plain;
  return { word, moving: false, ...STATES[word] };
}

/** The orders a lock takes, each `{ key, value }`, or `null` when it does not:
 *  the bolt itself when it can be written, else words of its `control` (a
 *  Matter lock's `lock` and `unlock`). `open` pulls the latch: the door opens. */
export function lockOrders(device) {
  const bolt = lockPoint(device);
  const control = pointOf(device, 'control');
  const said = (word) => {
    const known = control?.semantic === 'control' && control.access?.write === true && control.kind?.type === 'enum';
    const value = known ? enumChoice(control.kind.values, word) : null;
    return value ? { key: control.key, value } : null;
  };
  const turn = (value, word) => (bolt?.access?.write === true ? { key: bolt.key, value } : said(word));
  return { lock: turn(true, 'lock'), unlock: turn(false, 'unlock'), open: bolt ? said('open_door') : null };
}

/** Whether what the lock says confirms an order. An open door locks itself
 *  again or falls back to unlocked within seconds: either way it was not locked. */
export const confirms = (order, reading) => (order === 'lock'
  ? reading.word === 'locked'
  : ['unlocked', 'unlatched', 'unlocked_lock_n_go'].includes(reading.word));
