<script lang="ts">
  import { addKey } from "../lib/api";
  import { BUILTIN_SERVICES, keyName, parseDateInput, todayInput, validLabel } from "../lib/forms";
  import { keyHref } from "../lib/format";
  import ErrorNote from "../components/ErrorNote.svelte";
  import SecretInput from "../components/SecretInput.svelte";

  let service = $state("openai");
  let label = $state("");
  let issued = $state(todayInput());
  let expires = $state("");
  let memo = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);
  let secretInput = $state<SecretInput>();

  const labelOk = $derived(validLabel(label));
  const issuedAt = $derived(parseDateInput(issued));
  const name = $derived(keyName(service, label));

  function onsubmit(e: SubmitEvent) {
    e.preventDefault();
    if (busy || !labelOk || issuedAt === null) return;
    void secretInput?.send();
  }

  // `secret` lives only in this call; the field is emptied once Rust answers.
  async function save(secret: string) {
    if (issuedAt === null) return;
    busy = true;
    error = null;
    let saved = false;
    try {
      await addKey({ service, label, secret, issuedAt, expiresAt: parseDateInput(expires), memo });
      saved = true;
    } catch (err) {
      error = String(err);
    } finally {
      secretInput?.clear();
      busy = false;
    }
    if (saved) location.hash = keyHref(name);
    else secretInput?.focus();
  }
</script>

<section class="page">
  <h1>Add a key</h1>
  <form class="form-grid" {onsubmit} autocomplete="off">
    <label for="add-service">Service</label>
    <select id="add-service" class="input narrow" bind:value={service} disabled={busy}>
      {#each BUILTIN_SERVICES as s (s.id)}
        <option value={s.id}>{s.label}</option>
      {/each}
    </select>

    <label for="add-label">Label</label>
    <div class="inline">
      <input
        id="add-label"
        class="input label"
        bind:value={label}
        required
        disabled={busy}
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        aria-describedby="add-label-note"
      />
      {#if label === ""}
        <span id="add-label-note" class="muted">Like prod or dev</span>
      {:else if labelOk}
        <span id="add-label-note" class="muted">Saved as {name}</span>
      {:else}
        <span id="add-label-note" class="error-text">Use a-z, 0-9, - and _, starting with a letter or digit</span>
      {/if}
    </div>

    <label for="add-secret">API key</label>
    <SecretInput bind:this={secretInput} id="add-secret" submit={save} disabled={busy} />

    <label for="add-issued">Issued</label>
    <input id="add-issued" class="input date" type="date" bind:value={issued} required disabled={busy} />

    <label for="add-expires">Expires <span class="optional">(optional)</span></label>
    <input id="add-expires" class="input date" type="date" bind:value={expires} disabled={busy} />

    <label for="add-memo">Memo <span class="optional">(optional)</span></label>
    <textarea id="add-memo" class="input" rows="3" bind:value={memo} disabled={busy}></textarea>

    <span></span>
    <div class="form-buttons">
      <a href="#/keys" class="btn">Cancel</a>
      <button type="submit" class="btn btn-primary" disabled={busy || !labelOk || issuedAt === null}>
        {busy ? "Checking the key…" : "Check and save"}
      </button>
    </div>
  </form>
  <div class="wide">
    {#if busy}
      <p role="status" class="small-note">Checking the key…</p>
    {/if}
    <ErrorNote message={error} />
  </div>
  <p class="small-note wide">
    apiward sends one request to the service to make sure the key works before saving it. The key stays in apiward;
    your projects get a placeholder.
  </p>
</section>

<style>
  .page {
    padding: 20px 28px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .narrow {
    width: 200px;
  }
  .label {
    width: 184px;
  }
  .date {
    width: 160px;
  }
  .inline {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .wide {
    max-width: 560px;
  }
</style>
