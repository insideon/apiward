<script lang="ts">
  // An inline error shown as-is: kept in the page (no pop-up) and announced
  // (an inserted role="alert" element is read out).
  let { message }: { message: string | null } = $props();
</script>

{#if message}
  <div role="alert" class="note">{message}</div>
{/if}

<style>
  .note {
    padding: 8px 12px;
    border: 1px solid var(--danger-border);
    border-radius: 8px;
    background: var(--badge-danger-bg);
    color: var(--badge-danger-fg);
    overflow-wrap: anywhere;
  }
</style>
