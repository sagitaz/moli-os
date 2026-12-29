<script>
  import { onMount } from 'svelte';
  import { home, note } from '../lib/home.svelte.js';
  import { nukiStatus, probeNuki, removeNuki, saveNuki } from '../lib/nuki-setup.js';
  import { t } from '../../lib/i18n.svelte.js';
  import Icon from './Icon.svelte';

  /** The Nuki locks, from an owner's token of Nuki Web: Moli shows what the
   *  token sees, then adds it. Nothing to write in moli.toml, no restart. */
  let status = $state(null);
  let open = $state(false);
  let removing = $state(false);
  let token = $state('');
  let latch = $state(false);
  /** The locks seen, and by which token: another one is checked again. */
  let found = $state(null);
  let busy = $state('');
  let error = $state('');

  onMount(async () => {
    status = await nukiStatus();
  });

  const added = $derived(status?.source === 'dashboard');
  const typed = $derived(token.trim());
  const checked = $derived(!!found && found.token === typed);
  /** Without a new token, only the latch changes: nothing to check. */
  const keeping = $derived(added && status.running && !typed);
  // The browser itself says when what is typed here travels unencrypted.
  const inClear = globalThis.isSecureContext === false;

  function toggle() {
    open = !open;
    removing = false;
    forget();
    latch = status.latch;
  }

  function forget() {
    token = '';
    found = null;
    error = '';
  }

  /** One request; the house's code first when Moli does not know who asks. */
  async function ask(what, request, done) {
    if (busy) return;
    busy = what;
    error = '';
    const answer = await request();
    busy = '';
    if (answer.ok) done(answer.data);
    else if (answer.error === 'auth') {
      home.held = { label: t('systeme.nuki.titre'), reason: 'ton code', custom: () => ask(what, request, done) };
    } else error = t(`systeme.nuki.erreur.${answer.error}`);
  }

  function check() {
    const tried = typed;
    ask('check', () => probeNuki(tried), (data) => (found = { token: tried, locks: data.locks }));
  }

  function save() {
    const [given, opening, first] = [typed, latch, !added];
    ask('save', () => saveNuki({ token: given, latch: opening }), (data) => {
      status = data;
      open = false;
      forget();
      note(t(first ? 'systeme.nuki.faite' : 'systeme.nuki.changee'), 'info');
    });
  }

  function remove() {
    ask('remove', () => removeNuki(), (data) => {
      status = data;
      removing = false;
      forget();
      note(t('systeme.nuki.retiree'), 'info');
    });
  }

  function submit(event) {
    event.preventDefault();
    if (checked || keeping) save();
    else check();
  }
</script>

{#if status}
  <section class="card" class:done={status.source !== 'none' && (status.running || !added)} aria-label={t('systeme.nuki.titre')}>
    <div class="row">
      <span class="ico"><Icon name="lock" size={18} /></span>
      <div class="text">
        <b>{t('systeme.nuki.titre')}</b>
        <span class="muted">
          {#if status.source === 'configuration'}
            {t('systeme.nuki.configuration')}
          {:else if !added}
            {t('systeme.nuki.a_ajouter')}
          {:else if !status.running}
            {t('systeme.nuki.arretee')}
          {:else}
            {t(status.latch ? 'systeme.nuki.ajoutee_avec_gache' : 'systeme.nuki.ajoutee_sans_gache')}
          {/if}
        </span>
      </div>
      {#if status.source !== 'configuration'}
        <div class="buttons">
          {#if added}
            <button type="button" class="btn" disabled={!!busy} aria-expanded={removing} onclick={() => ((removing = !removing), (open = false), forget())}>{t('systeme.nuki.retirer')}</button>
          {/if}
          <button type="button" class="btn" disabled={!!busy} aria-expanded={open} onclick={toggle}>
            {t(open ? 'systeme.nuki.fermer' : added ? 'systeme.nuki.changer' : 'systeme.nuki.ajouter')}
          </button>
        </div>
      {/if}
    </div>

    {#if removing}
      <div class="ask" role="group" aria-label={t('systeme.nuki.retrait_titre')}>
        <b>{t('systeme.nuki.retrait_titre')}</b>
        <small class="muted">{t('systeme.nuki.retrait_aide')}</small>
        <div class="buttons">
          <button type="button" class="btn primary" disabled={!!busy} onclick={remove}>{t('systeme.nuki.retrait_confirmer')}</button>
          <button type="button" class="btn" disabled={!!busy} onclick={() => ((removing = false), (error = ''))}>{t('systeme.nuki.retrait_annuler')}</button>
        </div>
      </div>
    {/if}

    {#if open}
      <form class="form" onsubmit={submit} autocomplete="off" data-unsaved={typed ? '' : undefined}>
        <ol class="steps">
          <li>
            {t('systeme.nuki.etape1')}
            <a class="btn" href="https://web.nuki.io" target="_blank" rel="noopener noreferrer">{t('systeme.nuki.ouvrir')}</a>
          </li>
          <li>{t('systeme.nuki.etape2', { view: 'smartlock.readonly', action: 'smartlock.action' })}</li>
          <li>{t('systeme.nuki.etape3')}</li>
        </ol>
        <label class="field">
          {t(added && status.running ? 'systeme.nuki.nouveau_jeton' : 'systeme.nuki.jeton')}
          <input type="password" bind:value={token} disabled={!!busy} spellcheck="false" autocomplete="new-password" />
        </label>
        {#if inClear}<small class="muted">{t('systeme.nuki.en_clair')}</small>{/if}

        {#if checked}
          <div class="found" role="status">
            <span>{t('systeme.nuki.trouvees')}</span>
            <ul>
              {#each found.locks as lock, i (i)}
                <li>
                  <b>{lock.name ?? t('systeme.nuki.sans_nom')}</b>
                  <span class="muted">{[lock.model, lock.online ? lock.state && t(`systeme.nuki.etat.${lock.state}`) : t('systeme.nuki.hors_ligne')].filter(Boolean).join(' · ')}</span>
                </li>
              {/each}
            </ul>
          </div>
        {/if}

        {#if checked || keeping}
          <label class="choice">
            <input type="checkbox" bind:checked={latch} disabled={!!busy} />
            <span><b>{t('systeme.nuki.gache')}</b><small class="muted">{t('systeme.nuki.gache_aide')}</small></span>
          </label>
          <button class="btn primary" disabled={!!busy || (keeping && latch === status.latch)}>
            {t(busy === 'save' ? 'systeme.nuki.enregistrement' : added ? 'systeme.nuki.enregistrer' : 'systeme.nuki.ajouter')}
          </button>
        {:else}
          <button class="btn primary" disabled={!!busy || !typed}>{t(busy === 'check' ? 'systeme.nuki.verification' : 'systeme.nuki.verifier')}</button>
        {/if}
        <small class="muted">{t('systeme.nuki.code_demande')}</small>
      </form>
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </section>
{/if}

<style>
  .card {
    display: grid;
    gap: 14px;
    padding: 16px 18px;
    border-radius: var(--r-md);
    background: var(--warm-soft);
  }

  .card.done {
    background: var(--surface-2);
  }

  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }

  .ico {
    width: 36px;
    height: 36px;
    border-radius: 50%;
    display: grid;
    place-items: center;
    background: var(--surface);
    color: var(--warm-ink);
  }

  .done .ico {
    color: var(--good);
  }

  .text {
    display: grid;
    gap: 2px;
    flex: 1;
    min-width: 220px;
  }

  .text .muted {
    font-size: 13px;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .btn {
    display: inline-block;
    justify-self: start;
    border: 0;
    border-radius: 999px;
    padding: 9px 16px;
    font: inherit;
    font-weight: 650;
    background: var(--surface);
    color: var(--ink);
    cursor: pointer;
    text-decoration: none;
  }

  .btn.primary {
    background: var(--warm);
    color: var(--on-warm);
  }

  .btn:disabled {
    opacity: 0.5;
    cursor: default;
  }

  .form,
  .ask,
  .found {
    display: grid;
    gap: 10px;
  }

  .steps {
    margin: 0;
    padding-left: 1.3em;
    display: grid;
    gap: 8px;
  }

  .steps li {
    overflow-wrap: anywhere;
  }

  .steps .btn {
    margin-left: 8px;
    padding: 5px 12px;
  }

  .field {
    display: grid;
    gap: 4px;
    font-size: 12px;
    font-weight: 650;
    color: var(--ink-2);
  }

  .field input {
    font: inherit;
    font-size: 14px;
    padding: 9px 12px;
    border-radius: var(--r-sm);
    border: 1px solid var(--line);
    background: var(--surface);
    color: var(--ink);
    min-width: 0;
  }

  .found {
    gap: 6px;
    padding: 12px 14px;
    border-radius: var(--r-sm);
    background: var(--surface);
  }

  .found ul {
    margin: 0;
    padding: 0;
    list-style: none;
    display: grid;
    gap: 6px;
  }

  .found li {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 8px;
    overflow-wrap: anywhere;
  }

  .choice {
    display: flex;
    gap: 10px;
    align-items: start;
    cursor: pointer;
  }

  .choice span {
    display: grid;
    gap: 2px;
  }

  .choice input {
    width: 20px;
    height: 20px;
    margin: 0;
    flex: none;
  }

  small {
    font-size: 12px;
  }

  .btn:focus-visible,
  input:focus-visible {
    outline: 2px solid currentColor;
    outline-offset: 2px;
  }

  .error {
    margin: 0;
    color: var(--alert);
  }
</style>
