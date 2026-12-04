<script lang="ts">
  import { onMount } from "svelte";
  import { listKeys, type KeyStatus, type KeyView } from "./lib/api";

  let keys = $state<KeyView[]>([]);
  let error = $state<string | null>(null);
  let loading = $state(true);

  function statusText(s: KeyStatus): string {
    switch (s.kind) {
      case "ok":
        return "OK";
      case "expiring_soon":
        return s.days === 0 ? "Expires today" : `Expires in ${s.days} d`;
      case "expired":
        return "Expired";
      case "rejected":
        return "Rejected";
      case "check_failed":
        return "Check failed";
      case "unchecked":
        return "Not checked";
    }
  }

  async function refresh() {
    loading = true;
    try {
      keys = await listKeys();
      error = null;
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  onMount(refresh);
</script>

<main>
  <h1>apiward</h1>
  {#if error}
    <p class="error">{error}</p>
  {:else if loading}
    <p>Loading…</p>
  {:else if keys.length === 0}
    <p>No keys yet.</p>
  {:else}
    <table>
      <thead>
        <tr>
          <th>Key</th>
          <th>Status</th>
          <th>Ends in</th>
          <th>Projects</th>
          <th>Last 4</th>
        </tr>
      </thead>
      <tbody>
        {#each keys as k (k.name)}
          <tr>
            <td>{k.name}</td>
            <td>{statusText(k.status)}</td>
            <td>{k.days_left === null ? "—" : `${k.days_left} d`}</td>
            <td>{k.projects}</td>
            <td>…{k.hint}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</main>

<style>
  h1 {
    font-size: 15px;
    margin: 0 0 12px;
  }
  table {
    border-collapse: collapse;
    width: 100%;
  }
  th,
  td {
    text-align: left;
    padding: 4px 8px;
    border-bottom: 1px solid rgba(128, 128, 128, 0.3);
  }
  .error {
    color: #c62828;
  }
</style>
