<script>
  import { onDestroy } from 'svelte';
  import { device, home, hub, value, act, nameOf, doorOpen, lowBattery, num } from '../lib/home.svelte.js';
  import { t } from '../../lib/i18n.svelte.js';
  import { completionGuard } from '../lib/completion-guard.js';
  import { confirms, lockOrders, lockReading } from '../lib/lock.js';
  import Icon from './Icon.svelte';

  /** A lock: what it says of itself, its door when it knows it, and its orders.
   *  It answers before its bolt moves: the tile shows what the lock says,
   *  never what was asked. Unlocking goes through the house's guard like any
   *  order (the code is asked by its own sheet); opening the door asks once
   *  more here. `card`: a card of its own (the Accueil), else inside a room's. */
  let { id, name = null, card = false } = $props();

  /** The driver reads a Nuki closely for 30 s after an order: past that, and a
   *  little more, a lock that said nothing has not obeyed. */
  const PATIENCE = 45_000;
  /** How long « sent » stays readable when the lock confirms at once. */
  const SEEN = 1_500;
  /** An unanswered « Really open? » does not wait for the next hand on the screen. */
  const CONFIRM = 15_000;

  const d = $derived(device(id));
  const label = $derived(nameOf(id, name));
  const online = $derived(!!d && d.online !== false);
  const live = $derived(online && hub.connected === true);
  const reading = $derived(lockReading(d, (key) => value(id, key)));
  const orders = $derived(lockOrders(d));
  const readOnly = $derived(!orders.lock && !orders.unlock && !orders.open);
  const word = $derived(t(`commun.serrure.etat.${reading.word}`));

  const door = $derived(doorOpen(id));
  const battery = $derived(value(id, 'battery'));
  const flat = $derived(lowBattery(id));

  let sending = $state(null);
  let feedback = $state('');
  /** The order sent, until the lock's own word confirms it. */
  let asked = $state(null);
  let confirming = $state(false);
  const completion = completionGuard();
  onDestroy(() => completion.change());
  $effect(() => {
    void id;
    completion.change();
    sending = null;
    feedback = '';
    asked = null;
    confirming = false;
  });

  const done = $derived(!!asked && confirms(asked.order, reading));
  $effect(() => {
    if (!done) return;
    const timer = setTimeout(() => {
      asked = null;
      feedback = '';
    }, SEEN);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    if (!asked || done) return;
    const left = Math.max(0, asked.at + PATIENCE - Date.now());
    const timer = setTimeout(() => (feedback = 'unconfirmed'), left);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    if (!confirming) return;
    const timer = setTimeout(() => (confirming = false), CONFIRM);
    return () => clearTimeout(timer);
  });
  // Nobody can open a door that no longer answers: the question goes too.
  $effect(() => {
    if (!live) confirming = false;
  });

  /** The held order, by its id: its sheet closed without a code, nothing waits. */
  let held = $state(null);
  $effect(() => {
    if (feedback === 'held' && home.held?.id !== held) feedback = '';
  });

  function follow(order) {
    asked = { order, at: Date.now() };
    feedback = 'sent';
  }

  const ACTIONS = {
    lock: { label: 'commun.serrure.verrouiller', icon: 'lock' },
    unlock: { label: 'commun.serrure.deverrouiller', icon: 'lock-open' },
    open: { label: 'commun.serrure.ouvrir', icon: 'door-open' },
  };
  const caption = (order) => t('commun.action', { label, action: t(ACTIONS[order].label) });

  async function send(order) {
    const to = orders[order];
    confirming = false;
    if (!to || !live || sending) return;
    // A new order supersedes what the previous one was waiting for.
    completion.change();
    const owns = completion.capture();
    asked = null;
    sending = order;
    feedback = 'sending';
    const point = `${id}/${to.key}`;
    const result = await act(point, to.value, caption(order));
    if (!owns()) return;
    sending = null;
    if (result === 'ok') return follow(order);
    feedback = result;
    if (result === 'held' && home.held?.point === point) {
      held = home.held.id;
      home.held.onApproved = () => owns() && follow(order);
    }
  }
</script>

{#if d}
  <section class="lock" class:card class:tile={!card} class:offline={!online} aria-label={label}>
    <div class="head">
      <span class="badge {online ? reading.tone : ''}"><Icon name={online ? reading.icon : 'offline'} size={22} /></span>
      <div class="who">
        <h3>{label}</h3>
        <p class="state {online ? reading.tone : ''}">{online ? word : t('commun.serrure.hors_ligne')}</p>
      </div>
    </div>

    {#if !online && reading.word !== 'unknown'}
      <p class="note">{t('commun.serrure.dernier_etat', { etat: word })}</p>
    {/if}

    {#if door != null || flat || typeof battery === 'number' || readOnly}
      <div class="facts">
        {#if door === true}
          <span class="chip {reading.word === 'locked' ? 'alert' : 'warm'}"><Icon name="door-open" size={15} />{t('commun.serrure.porte_ouverte')}</span>
        {:else if door === false}
          <span class="chip"><Icon name="door-closed" size={15} />{t('commun.serrure.porte_fermee')}</span>
        {/if}
        {#if flat}
          <span class="chip alert"><Icon name="battery-alert" size={15} />{t('commun.serrure.pile_faible')}</span>
        {:else if typeof battery === 'number'}
          <span class="chip"><Icon name="battery" size={15} />{t('commun.serrure.pile', { n: num(battery) })}</span>
        {/if}
        {#if readOnly}<span class="chip">{t('commun.serrure.lecture_seule')}</span>{/if}
      </div>
    {/if}

    {#if !readOnly}
      <div class="actions">
        {#each ['lock', 'unlock'] as order (order)}
          {#if orders[order]}
            <button type="button" data-order={order} disabled={!live || !!sending} aria-label={caption(order)} onclick={() => send(order)}>
              <Icon name={ACTIONS[order].icon} size={18} />{t(ACTIONS[order].label)}
            </button>
          {/if}
        {/each}
        {#if orders.open && !confirming}
          <button type="button" data-order="open" disabled={!live || !!sending} aria-label={caption('open')} onclick={() => (confirming = true)}>
            <Icon name={ACTIONS.open.icon} size={18} />{t(ACTIONS.open.label)}
          </button>
        {/if}
      </div>
    {/if}

    {#if confirming}
      <div class="confirm" role="alert">
        <p>{t('commun.serrure.confirmer')}</p>
        <button type="button" onclick={() => (confirming = false)}>{t('commun.serrure.annuler')}</button>
        <button type="button" class="yes" onclick={() => send('open')}>{t('commun.serrure.confirmer_oui')}</button>
      </div>
    {/if}

    {#if feedback}
      <p class="note" class:bad={feedback === 'unconfirmed' || feedback === 'error'} role="status">{t(`commun.serrure.envoi.${feedback}`)}</p>
    {/if}
  </section>
{/if}

<style>
  .lock {
    display: grid;
    gap: 12px;
    min-width: 0;
  }

  .tile {
    padding: 14px;
    border-radius: var(--r-md);
    background: var(--surface-2);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 12px;
    min-width: 0;
  }

  .badge {
    flex: none;
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border-radius: 14px;
    background: var(--surface-2);
    color: var(--ink-2);
  }

  .tile .badge {
    background: var(--surface);
  }

  .badge.good {
    background: var(--good-soft);
    color: var(--good);
  }

  .badge.warm {
    background: var(--warm-soft);
    color: var(--warm-ink);
  }

  .badge.alert {
    background: var(--alert-soft);
    color: var(--alert);
  }

  .who {
    flex: 1;
    min-width: 0;
  }

  h3 {
    margin: 0;
    font-size: 16px;
    font-weight: 700;
    letter-spacing: -0.01em;
    line-height: 1.3;
    color: var(--ink);
    overflow-wrap: anywhere;
  }

  .state {
    margin: 2px 0 0;
    font-size: 14px;
    font-weight: 650;
    color: var(--ink-2);
  }

  .state.good {
    color: var(--good);
  }

  .state.warm {
    color: var(--warm-ink);
  }

  .state.alert {
    color: var(--alert);
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .tile .facts .chip:not(.warm, .alert) {
    background: var(--surface);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 7px;
    min-height: 46px;
    padding: 8px 12px;
    border: 1px solid var(--line);
    border-radius: var(--r-sm);
    background: var(--surface);
    color: var(--ink);
    font: inherit;
    font-size: 14px;
    font-weight: 650;
    cursor: pointer;
    touch-action: manipulation;
    transition: background-color 160ms ease;
  }

  .actions button {
    flex: 1 1 130px;
    min-width: 0;
  }

  button:disabled {
    background: var(--surface-2);
    color: var(--ink-3);
    cursor: default;
  }

  button:focus-visible {
    outline: 3px solid var(--cool);
    outline-offset: 2px;
  }

  @media (hover: hover) {
    button:not(:disabled):hover {
      background: var(--surface-3);
    }
  }

  .confirm {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    padding: 12px 14px;
    border-radius: var(--r-sm);
    background: var(--warm-soft);
    color: var(--warm-ink);
  }

  .confirm p {
    flex: 1 1 100%;
    margin: 0;
    font-size: 14px;
    font-weight: 600;
    line-height: 1.4;
  }

  .confirm button {
    flex: 1 1 110px;
    border: 0;
  }

  .confirm .yes,
  .confirm .yes:not(:disabled):hover {
    background: var(--warm-ink);
    color: var(--surface);
  }

  .note {
    margin: 0;
    font-size: 13px;
    line-height: 1.45;
    color: var(--ink-2);
  }

  .note.bad {
    color: var(--alert);
  }

  @media (prefers-reduced-motion: reduce) {
    button {
      transition: none;
    }
  }
</style>
