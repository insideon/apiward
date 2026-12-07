<script lang="ts">
  import { setWelcomed } from "../lib/api";
  import ErrorNote from "../components/ErrorNote.svelte";

  let { go }: { go: (hash: string) => void } = $props();
  let error = $state<string | null>(null);

  async function leave(hash: string) {
    try {
      await setWelcomed();
    } catch (e) {
      error = String(e);
      return;
    }
    go(hash);
  }
</script>

<section class="welcome">
  <h1>Welcome to apiward</h1>
  <ul>
    <li>apiward keeps your API keys out of your projects.</li>
    <li>Your apps get a placeholder; apiward adds the real key when they call the service.</li>
    <li>apiward never asks for a key in a notification or pop-up.</li>
  </ul>
  <ErrorNote message={error} />
  <div class="buttons">
    <button type="button" class="btn btn-primary" onclick={() => leave("#/add")}>
      Add your first key
    </button>
    <button type="button" class="btn" onclick={() => leave("#/keys")}>Later</button>
  </div>
</section>

<style>
  .welcome {
    display: flex;
    flex-direction: column;
    gap: 14px;
    max-width: 460px;
    margin: 0 auto;
    padding: 64px 24px;
  }
  ul {
    margin: 0;
    padding-left: 18px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    line-height: 1.4;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
</style>
