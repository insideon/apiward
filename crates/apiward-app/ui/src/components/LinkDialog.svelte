<script lang="ts">
  import { linkPreview, linkProject, pickProjectFolder } from "../lib/api";
  import { mentionsContainerHost, serviceOf } from "../lib/forms";
  import { shortPath } from "../lib/format";
  import ErrorNote from "./ErrorNote.svelte";
  import Modal from "./Modal.svelte";

  let {
    name,
    onclose,
    ondone,
  }: { name: string; onclose: () => void; ondone: () => Promise<void> } = $props();

  const service = $derived(serviceOf(name));
  let folder = $state<string | null>(null);
  let preview = $state<[string, string] | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let modal = $state<Modal>();
  let linkButton = $state<HTMLButtonElement>();

  async function choose() {
    // A failed or cancelled second pick must not leave Link enabled for the
    // folder picked before.
    folder = null;
    preview = null;
    busy = true;
    error = null;
    try {
      const picked = await pickProjectFolder();
      if (picked !== null) {
        const lines = await linkPreview(picked, service);
        folder = picked;
        preview = lines;
      }
    } catch (err) {
      error = String(err);
    } finally {
      busy = false;
    }
    if (preview) linkButton?.focus();
  }

  async function link() {
    if (folder === null) return;
    busy = true;
    error = null;
    try {
      await linkProject(name, folder);
      await ondone();
      busy = false;
      modal?.close();
    } catch (err) {
      error = String(err);
      busy = false;
    }
  }
</script>

<Modal bind:this={modal} title="Link a project to {name}" {busy} {onclose}>
  <div class="body">
    <div>
      <button type="button" class="btn" disabled={busy} onclick={choose}>Choose folder…</button>
    </div>
    {#if folder !== null && preview !== null}
      <p class="lead">{shortPath(folder)}/.env will be updated</p>
      <pre class="preview">{preview[0]}
{preview[1]}</pre>
      {#if mentionsContainerHost(preview)}
        <p class="small-note">Lerd project detected: using host.containers.internal</p>
      {/if}
    {/if}
    <ErrorNote message={error} />
    <div class="form-buttons">
      <button type="button" class="btn" disabled={busy} onclick={() => modal?.close()}>Cancel</button>
      <button
        bind:this={linkButton}
        type="button"
        class="btn btn-primary"
        disabled={busy || preview === null}
        onclick={link}>Link</button
      >
    </div>
  </div>
</Modal>

<style>
  .body {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .lead {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .preview {
    margin: 0;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--head-bg);
    font-size: 12px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
</style>
