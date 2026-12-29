import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { foundIsValid, nukiStatus, probeNuki, removeNuki, saveNuki, statusIsValid, tokenOf } from './nuki-setup.js';

const response = (data, status = 200) => ({ ok: status >= 200 && status < 300, status, json: async () => data });
const status = { source: 'dashboard', latch: false, running: true };
const found = { locks: [{ name: 'Entrée', model: 'Smart Lock (3/4)', online: true, state: 'locked' }, { model: 'Smart Door', online: false }] };
const recorder = (answer) => {
  const calls = [];
  return { calls, fetcher: async (...args) => { calls.push(args); return answer; } };
};

test('a token is one plain word, and anything else stays in the browser', async () => {
  assert.equal(tokenOf('  0123abc\n'), '0123abc');
  assert.equal(tokenOf('a'.repeat(512)), 'a'.repeat(512));
  const { calls, fetcher } = recorder(response(found));
  for (const bad of ['', '  ', 'two words', 'a\nb', 'jeton é', 'a'.repeat(513), null]) {
    assert.equal(tokenOf(bad), null, String(bad));
    assert.deepEqual(await probeNuki(bad, fetcher), { ok: false, error: 'invalid_token' });
  }
  assert.deepEqual(await saveNuki({ token: 'two words' }, fetcher), { ok: false, error: 'invalid_token' });
  assert.equal(calls.length, 0);
});

test('a try shows the locks; none is an error said apart', async () => {
  const { calls, fetcher } = recorder(response(found));
  assert.deepEqual(await probeNuki(' good ', fetcher), { ok: true, data: found });
  assert.deepEqual(calls, [['/api/integrations/nuki/probe', {
    method: 'POST', headers: { 'content-type': 'application/json', 'x-moli-origin': 'ui' }, body: '{"token":"good"}',
  }]]);
  assert.deepEqual(await probeNuki('good', recorder(response({ locks: [] })).fetcher), { ok: false, error: 'no_lock' });
});

test('the latch is said each time, the token only when there is a new one', async () => {
  for (const [given, body] of [
    [{ token: 'good', latch: true }, { token: 'good', latch: true }],
    [{ token: ' ', latch: true }, { latch: true }],
    [{ token: 'good' }, { token: 'good', latch: false }],
    [{ latch: 'yes' }, { latch: false }],
  ]) {
    const { calls, fetcher } = recorder(response(status));
    assert.deepEqual(await saveNuki(given, fetcher), { ok: true, data: status });
    assert.equal(calls[0][0], '/api/integrations/nuki');
    assert.equal(calls[0][1].method, 'POST');
    assert.deepEqual(JSON.parse(calls[0][1].body), body);
  }
});

test('a removal is a DELETE without a body', async () => {
  const { calls, fetcher } = recorder(response({ ...status, source: 'none', running: false }));
  assert.equal((await removeNuki(fetcher)).ok, true);
  assert.deepEqual(calls, [['/api/integrations/nuki', { method: 'DELETE', headers: { 'x-moli-origin': 'ui' } }]]);
});

test('no card without an answer Moli really gives', async () => {
  assert.deepEqual(await nukiStatus(recorder(response(status)).fetcher), status);
  for (const answer of [response({ error: 'unavailable' }, 503), response({}, 404), response(null), response({ ...status, source: 'x' })]) {
    assert.equal(await nukiStatus(recorder(answer).fetcher), null);
  }
  assert.equal(await nukiStatus(async () => { throw new TypeError(); }), null);
  assert.equal(statusIsValid({ source: 'none', latch: 0, running: false }), false);
  assert.equal(foundIsValid({ locks: [{ model: 'x', online: 'yes' }] }), false);
  assert.equal(foundIsValid({ locks: [{ model: 'x', online: true, state: '<b>' }] }), false);
});

test('who may not is told apart from who did not say who they are', async () => {
  const refused = async (data, code) => (await probeNuki('good', recorder(response(data, code)).fetcher)).error;
  assert.equal(await refused({ error: 'une phrase' }, 403), 'auth');
  assert.equal(await refused(null, 403), 'auth');
  assert.equal(await refused({ error: 'owner_required' }, 403), 'owner_required');
  assert.equal(await refused({ error: 'token_refused' }, 422), 'token_refused');
  assert.equal(await refused('Too many requests', 429), 'busy');
  assert.equal(await refused({ error: 'secret detail' }, 500), 'server');
  assert.equal(await refused({ nothing: true }, 200), 'server');
  assert.equal((await probeNuki('good', async () => { throw new TypeError(); })).error, 'network');
});

test('each error and each state of a lock has its words, in both languages', () => {
  const source = readFileSync(new URL('./nuki-setup.js', import.meta.url), 'utf8');
  const errors = [...source.match(/ERRORS = new Set\(\[([^\]]+)\]/)[1].matchAll(/'(\w+)'/g)].map((m) => m[1]);
  assert.ok(errors.length > 10);
  const model = readFileSync(new URL('../../../../crates/moli-nuki/src/model.rs', import.meta.url), 'utf8');
  const states = [...model.match(/LOCK_STATES[^;]+;/)[0].matchAll(/"(\w+)"/g)].map((m) => m[1]);
  assert.ok(states.length > 10);
  for (const language of ['fr', 'en']) {
    const words = JSON.parse(readFileSync(new URL(`../../../../locales/${language}/systeme.json`, import.meta.url), 'utf8'));
    for (const error of [...errors, 'network', 'server']) assert.ok(words[`systeme.nuki.erreur.${error}`], `${language}: ${error}`);
    for (const state of states) assert.ok(words[`systeme.nuki.etat.${state}`], `${language}: ${state}`);
  }
});
