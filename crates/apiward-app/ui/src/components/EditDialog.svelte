<script lang="ts">
  import { editKey, type KeyMeta } from "../lib/api";
  import { expiryEdit, parseDateInput } from "../lib/forms";
  import ErrorNote from "./ErrorNote.svelte";
  import Modal from "./Modal.svelte";

  let {
    meta,
    onclose,
    ondone,
  }: { meta: KeyMeta; onclose: () => void; ondone: () => Promise<void> } = $props();

  // The form starts from the key as it was when the dialog opened.
  const initial = (() => ({ issued: meta.issued_at, expires: meta.expires_at, memo: meta.memo }))();
  let issued = $state(initial.issued);
  let expires = $state(initial.expires ?? "");
  let noExpiry = $state(initial.expires === null);
  let memo = $state(initial.memo);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let modal = $state<Modal>();

  const issuedAt = $derived(parseDateInput(issued));

  async function onsubmit(e: SubmitEvent) {
    e.preventDefault();
    if (busy || issuedAt === null) return;
    const edit = {
      issuedAt: issuedAt === initial.issued ? null : issuedAt,
      expiresAt: expiryEdit(initial.expires, noExpiry, expires),
      memo: memo === initial.memo ? null : memo,
    };
    if (edit.issuedAt === null && edit.expiresAt === "keep" && edit.memo === null) {
      modal?.close();
      return;
    }
    busy = true;
    error = null;
    try {
      await editKey(meta.name, edit);
      await ondone();
      busy = false;
      modal?.close();
    } catch (err) {
      error = String(err);
      busy = false;
    }
  }
</script>

<Modal bind:this={modal} title="Edit {meta.name}" {busy} {onclose}>
  <form class="form-grid" {onsubmit} autocomplete="off">
    <label for="edit-issued">Issued</label>
    <input id="edit-issued" class="input date" type="date" bind:value={issued} required disabled={busy} />

    <label for="edit-expires">Expires</label>
    <input id="edit-expires" class="input date" type="date" bind:value={expires} disabled={busy || noExpiry} />

    <span></span>
    <label class="check-row plain">
      <input type="checkbox" bind:checked={noExpiry} disabled={busy} />
      No expiry date
    </label>

    <label for="edit-memo">Memo</label>
    <textarea id="edit-memo" class="input" rows="3" bind:value={memo} disabled={busy}></textarea>

    <span></span>
    <div class="form-buttons">
      <button type="button" class="btn" disabled={busy} onclick={() => modal?.close()}>Cancel</button>
      <button type="submit" class="btn btn-primary" disabled={busy || issuedAt === null}>
        {busy ? "Saving…" : "Save"}
      </button>
    </div>
  </form>
  <div class="note"><ErrorNote message={error} /></div>
</Modal>

<style>
  .form-grid {
    grid-template-columns: 90px 1fr;
  }
  .date {
    width: 160px;
  }
  .plain {
    font-weight: 400;
  }
  .note {
    margin-top: 10px;
  }
</style>
