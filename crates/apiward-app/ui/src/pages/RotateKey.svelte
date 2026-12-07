<script lang="ts">
  import { markOldKeyRevoked, openIssuePage, rotateKey } from "../lib/api";
  import { isBuiltinService, parseDateInput, serviceOf } from "../lib/forms";
  import { keyHref } from "../lib/format";
  import ErrorNote from "../components/ErrorNote.svelte";
  import SecretInput from "../components/SecretInput.svelte";

  let { name }: { name: string } = $props();

  const service = $derived(serviceOf(name));
  let expires = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);
  /** Linked projects reported by a successful rotation. */
  let rotated = $state<number | null>(null);
  let revoked = $state(false);
  let revoking = $state(false);
  let secretInput = $state<SecretInput>();

  function onsubmit(e: SubmitEvent) {
    e.preventDefault();
    if (!busy) void secretInput?.send();
  }

  // `secret` lives only in this call; the field is emptied once Rust answers.
  async function rotate(secret: string) {
    busy = true;
    error = null;
    try {
      const done = await rotateKey(name, secret, parseDateInput(expires));
      rotated = done.projects;
    } catch (err) {
      error = String(err);
    } finally {
      secretInput?.clear();
      busy = false;
    }
    if (rotated === null) secretInput?.focus();
  }

  async function openPage() {
    error = null;
    try {
      await openIssuePage(service);
    } catch (err) {
      error = String(err);
    }
  }

  async function onRevokedChange(e: Event & { currentTarget: HTMLInputElement }) {
    if (!e.currentTarget.checked) return;
    const box = e.currentTarget;
    revoking = true;
    error = null;
    try {
      await markOldKeyRevoked(name);
      revoked = true;
    } catch (err) {
      box.checked = false;
      error = String(err);
    } finally {
      revoking = false;
    }
  }

  function keepWorking(n: number): string {
    return n === 1
      ? "1 linked project keeps working — no .env changes needed."
      : `${n} linked projects keep working — no .env changes needed.`;
  }
</script>

<section class="page">
  <a href={keyHref(name)} class="back">‹ {name}</a>
  <h1>Rotate {name}</h1>

  {#if rotated === null}
    <section class="step" aria-labelledby="rotate-step1">
      <h2 id="rotate-step1">1. Create a new key</h2>
      {#if isBuiltinService(service)}
        <div><button type="button" class="btn" onclick={openPage}>Open {service} key page</button></div>
      {:else}
        <p class="small-note">Create a new key at {service}.</p>
      {/if}
    </section>

    <section class="step" aria-labelledby="rotate-step2">
      <h2 id="rotate-step2">2. Paste it here</h2>
      <form class="form-grid" {onsubmit} autocomplete="off">
        <label for="rotate-secret">New key</label>
        <SecretInput bind:this={secretInput} id="rotate-secret" submit={rotate} disabled={busy} />

        <label for="rotate-expires">New expiry date <span class="optional">(optional)</span></label>
        <input id="rotate-expires" class="input date" type="date" bind:value={expires} disabled={busy} />

        <span></span>
        <div class="form-buttons">
          <a href={keyHref(name)} class="btn">Cancel</a>
          <button type="submit" class="btn btn-primary" disabled={busy}>
            {busy ? "Checking the key…" : "Rotate"}
          </button>
        </div>
      </form>
      {#if busy}
        <p role="status" class="small-note">Checking the key…</p>
      {/if}
    </section>
  {:else}
    <div role="status" class="done">
      <p>{keepWorking(rotated)}</p>
    </div>
    <label class="check-row">
      <input type="checkbox" disabled={revoked || revoking} onchange={onRevokedChange} />
      I revoked the old key at {service}
    </label>
    {#if isBuiltinService(service) && !revoked}
      <div><button type="button" class="btn" onclick={openPage}>Open {service} key page</button></div>
    {/if}
    <div><a href={keyHref(name)} class="btn btn-primary">Done</a></div>
  {/if}

  <div class="wide"><ErrorNote message={error} /></div>
</section>

<style>
  .page {
    padding: 16px 24px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .back {
    font-size: 12px;
    text-decoration: none;
    align-self: flex-start;
  }
  .step {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .date {
    width: 160px;
  }
  .done p {
    margin: 0;
  }
  .wide {
    max-width: 560px;
  }
</style>
