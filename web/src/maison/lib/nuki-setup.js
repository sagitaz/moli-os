// The Nuki locks of an account, added from the dashboard with a token of Nuki
// Web. The token goes to Moli's vault and never comes back. Authentication is
// left to the caller (a 403 is `auth`, unless the house has other owners), so
// a refused write is never replayed silently.

const PATH = '/api/integrations/nuki';
const ERRORS = new Set([
  'invalid_token', 'token_refused', 'no_lock', 'busy', 'silent', 'probe_failed', 'owner_required',
  'configuration_locked', 'no_vault', 'persistence_failed', 'revocation_not_persisted', 'not_found',
  'shutting_down', 'unavailable',
]);
const SOURCES = new Set(['none', 'dashboard', 'configuration']);
const MAX_TOKEN = 512;
const text = (value, max = 128) => typeof value === 'string' && value.length <= max && !/[\u0000-\u001f\u007f]/.test(value);

/** What was pasted, as one plain word (Moli's own rule), or null. */
export function tokenOf(input) {
  const token = String(input ?? '').trim();
  return token.length <= MAX_TOKEN && /^[\x21-\x7e]+$/.test(token) ? token : null;
}

export const statusIsValid = (data) =>
  SOURCES.has(data?.source) && typeof data.latch === 'boolean' && typeof data.running === 'boolean';

const lockIsValid = (lock) =>
  text(lock?.model, 64) && typeof lock.online === 'boolean' && (lock.name === undefined || text(lock.name, 200))
  && (lock.state === undefined || /^[a-z_]{1,40}$/.test(lock.state));

export const foundIsValid = (data) => Array.isArray(data?.locks) && data.locks.length <= 200 && data.locks.every(lockIsValid);

async function call(method, path, body, validate, fetcher) {
  let response;
  try {
    response = await fetcher(path, {
      method,
      headers: { 'x-moli-origin': 'ui', ...(body ? { 'content-type': 'application/json' } : {}) },
      ...(body ? { body: JSON.stringify(body) } : {}),
    });
  } catch {
    return { ok: false, error: 'network' };
  }
  let data = null;
  try { data = await response.json(); } catch { /* not JSON */ }
  if (response.status === 403 && data?.error !== 'owner_required') return { ok: false, error: 'auth' };
  if (!response.ok) return { ok: false, error: ERRORS.has(data?.error) ? data.error : response.status === 429 ? 'busy' : 'server' };
  return validate(data) ? { ok: true, data } : { ok: false, error: 'server' };
}

/** How the house holds its locks; `null` when this Moli knows nothing of Nuki. */
export async function nukiStatus(fetcher = globalThis.fetch) {
  const answer = await call('GET', PATH, null, statusIsValid, fetcher);
  return answer.ok ? answer.data : null;
}

/** The locks a token sees. Moli keeps nothing of it. */
export async function probeNuki(input, fetcher = globalThis.fetch) {
  const token = tokenOf(input);
  if (!token) return { ok: false, error: 'invalid_token' };
  const answer = await call('POST', `${PATH}/probe`, { token }, foundIsValid, fetcher);
  return answer.ok && !answer.data.locks.length ? { ok: false, error: 'no_lock' } : answer;
}

/** Adds the locks, or changes what was given: without a token, today's stays. */
export async function saveNuki({ token: input = '', latch = false } = {}, fetcher = globalThis.fetch) {
  const typed = String(input ?? '').trim() !== '';
  const token = typed ? tokenOf(input) : null;
  if (typed && !token) return { ok: false, error: 'invalid_token' };
  return call('POST', PATH, { ...(token ? { token } : {}), latch: latch === true }, statusIsValid, fetcher);
}

export const removeNuki = (fetcher = globalThis.fetch) => call('DELETE', PATH, null, statusIsValid, fetcher);
