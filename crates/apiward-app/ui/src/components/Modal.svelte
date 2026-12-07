<script lang="ts">
  // A native modal <dialog>: opens on mount, focuses its first field, and
  // closes on Escape unless `busy`. `close()` calls `onclose` after the dialog
  // has closed, so the parent can move focus back to the opener.
  import { onMount, type Snippet } from "svelte";

  let {
    title,
    busy = false,
    onclose,
    children,
  }: { title: string; busy?: boolean; onclose: () => void; children: Snippet } = $props();

  const titleId = $props.id();
  let dlg = $state<HTMLDialogElement>();

  export function close(): void {
    if (dlg?.open) dlg.close();
    onclose();
  }

  function oncancel(e: Event) {
    e.preventDefault();
    if (!busy) close();
  }

  onMount(() => {
    if (!dlg) return;
    dlg.showModal();
    dlg.querySelector<HTMLElement>("input, select, textarea, button")?.focus();
    return () => {
      if (dlg?.open) dlg.close();
    };
  });
</script>

<dialog bind:this={dlg} aria-labelledby={titleId} {oncancel}>
  <h1 id={titleId} class="title">{title}</h1>
  {@render children()}
</dialog>

<style>
  dialog {
    width: min(480px, calc(100vw - 48px));
    box-sizing: border-box;
    padding: 18px 20px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg);
    color: var(--text);
  }
  dialog::backdrop {
    background: rgb(0 0 0 / 0.3);
  }
  .title {
    font-size: 15px;
    margin-bottom: 12px;
  }
</style>
