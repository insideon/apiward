<script lang="ts">
  // Stand-in for screens that later tasks build (forms and settings).
  import { keyHref } from "../lib/format";

  let { title, keyName = null }: { title: string; keyName?: string | null } = $props();
</script>

<section class="page">
  {#if keyName}
    <a href={keyHref(keyName)} class="back">‹ {keyName}</a>
  {:else}
    <a href="#/keys" class="back">‹ Keys</a>
  {/if}
  <h1>{title}</h1>
  <p class="muted">This screen is not ready yet.</p>
</section>

<style>
  .page {
    padding: 16px 24px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .back {
    font-size: 12px;
    text-decoration: none;
  }
</style>
