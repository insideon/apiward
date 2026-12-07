<script lang="ts">
  import { tick } from "svelte";
  import { cleanEnv, removeKey, type CleanResult } from "../lib/api";
  import { serviceOf } from "../lib/forms";
  import { folderName, shortPath } from "../lib/format";
  import ErrorNote from "./ErrorNote.svelte";
  import Modal from "./Modal.svelte";

  let {
    name,
    projects,
    onclose,
    onremoved,
  }: {
    name: string;
    /** Projects linked now, shown before removing. */
    projects: string[];
    onclose: () => void;
    /** After the key is gone and the .env step is shown or done. */
    onremoved: () => void;
  } = $props();

  let busy = $state(false);
  let error = $state<string | null>(null);
  /** Projects the daemon reported as linked; set once the key is removed. */
  let affected = $state<string[] | null>(null);
  let cleaned = $state<CleanResult[] | null>(null);
  let modal = $state<Modal>();
  let doneButton = $state<HTMLButtonElement>();
  let cleanButton = $state<HTMLButtonElement>();

  async function remove() {
    busy = true;
    error = null;
    try {
      const linked = await removeKey(name);
      busy = false;
      if (linked.length === 0) {
        // Nothing to clean up: leave at once (unmounting closes the dialog).
        onremoved();
        return;
      }
      affected = linked;
      await tick();
      cleanButton?.focus();
    } catch (err) {
      error = String(err);
      busy = false;
    }
  }

  async function clean() {
    if (!affected) return;
    busy = true;
    error = null;
    try {
      cleaned = await cleanEnv(affected, serviceOf(name));
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
    doneButton?.focus();
  }

  function cleanError(r: CleanResult): string | null {
    return "Err" in r[1] ? r[1].Err : null;
  }
</script>

<Modal bind:this={modal} title="Remove key" {busy} onclose={affected === null ? onclose : onremoved}>
  {#if affected === null}
    <p class="lead">Remove {name}? Linked projects stop working immediately.</p>
    {#if projects.length > 0}
      <ul class="box">
        {#each projects as p (p)}
          <li>{folderName(p)} <span class="muted" title={p}>{shortPath(p)}</span></li>
        {/each}
      </ul>
    {:else}
      <p class="small-note">No linked projects.</p>
    {/if}
    <div class="note"><ErrorNote message={error} /></div>
    <div class="form-buttons">
      <button type="button" class="btn" disabled={busy} onclick={() => modal?.close()}>Cancel</button>
      <button type="button" class="btn btn-danger" disabled={busy} onclick={remove}>
        {busy ? "Removing…" : "Remove"}
      </button>
    </div>
  {:else}
    <p role="status" class="lead">{name} was removed. These projects were linked to it:</p>
    <ul class="box">
      {#each cleaned ?? affected.map((p): CleanResult => [p, { Ok: null }]) as r (r[0])}
        {@const failed = cleaned ? cleanError(r) : null}
        <li>
          {folderName(r[0])} <span class="muted" title={r[0]}>{shortPath(r[0])}</span>
          {#if cleaned}
            {#if failed}
              <div class="error-text small">{failed}</div>
            {:else}
              <span class="muted small">· .env updated</span>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
    <div class="note"><ErrorNote message={error} /></div>
    <div class="form-buttons">
      {#if cleaned === null}
        <button bind:this={cleanButton} type="button" class="btn" disabled={busy} onclick={clean}>
          Remove the two lines from these .env files
        </button>
      {/if}
      <button bind:this={doneButton} type="button" class="btn btn-primary" disabled={busy} onclick={() => modal?.close()}
        >Done</button
      >
    </div>
  {/if}
</Modal>

<style>
  .lead {
    margin: 0 0 10px;
  }
  .box {
    list-style: none;
    margin: 0 0 10px;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .box li {
    padding: 8px 10px;
    overflow-wrap: anywhere;
  }
  .box li + li {
    border-top: 1px solid var(--row-border);
  }
  .small {
    font-size: 12px;
  }
  .note {
    margin-bottom: 10px;
  }
</style>
