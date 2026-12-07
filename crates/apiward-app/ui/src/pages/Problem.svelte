<script lang="ts">
  import { listKeys } from "../lib/api";
  import { clearProblem, reportProblem } from "../lib/problem.svelte";

  let { message }: { message: string } = $props();
  let trying = $state(false);

  async function retry() {
    trying = true;
    try {
      await listKeys();
      clearProblem();
    } catch (e) {
      reportProblem(String(e));
    } finally {
      trying = false;
    }
  }
</script>

<section class="problem">
  <svg aria-hidden="true" width="40" height="40" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"
    ><path d="M12 3l10 18H2z"></path><path d="M12 10v5M12 18v.5"></path></svg
  >
  <h1>apiward can't load your keys</h1>
  <p role="alert" class="message">{message}</p>
  <button type="button" class="btn btn-primary" disabled={trying} onclick={retry}>
    {trying ? "Trying…" : "Try again"}
  </button>
</section>

<style>
  .problem {
    height: 100%;
    box-sizing: border-box;
    padding: 40px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 12px;
    text-align: center;
    color: var(--muted);
  }
  .problem h1 {
    color: var(--text);
  }
  .message {
    margin: 0;
    max-width: 460px;
    color: var(--text);
    overflow-wrap: anywhere;
  }
</style>
