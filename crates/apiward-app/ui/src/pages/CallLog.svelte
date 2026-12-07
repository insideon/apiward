<script lang="ts">
  import { onMount } from "svelte";
  import { callLog, listKeys, type CallRecord } from "../lib/api";
  import { callStatusLabel, folderName, keyHref, localTime } from "../lib/format";
  import { reportProblem } from "../lib/problem.svelte";
  import ErrorNote from "../components/ErrorNote.svelte";

  const LIMIT = 200;

  let keyNames = $state<string[]>([]);
  let key = $state("");
  let project = $state("");
  /** Projects seen in the call log, offered in the project filter. */
  let projects = $state<string[]>([]);
  let records = $state<CallRecord[] | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(false);

  async function load() {
    loading = true;
    try {
      const got = await callLog({
        key: key || undefined,
        project: project || undefined,
        limit: LIMIT,
      });
      records = got;
      error = null;
      const seen = new Set(projects);
      for (const r of got) seen.add(r.project);
      projects = [...seen].sort((a, b) => folderName(a).localeCompare(folderName(b)));
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  onMount(async () => {
    try {
      keyNames = (await listKeys()).map((k) => k.name).sort();
    } catch (e) {
      reportProblem(String(e));
      return;
    }
    await load();
  });
</script>

<section class="page">
  <div class="head">
    <h1>Call log</h1>
    <label>
      <span class="muted">Key</span>
      <select bind:value={key} onchange={load}>
        <option value="">All keys</option>
        {#each keyNames as k (k)}
          <option value={k}>{k}</option>
        {/each}
      </select>
    </label>
    <label>
      <span class="muted">Project</span>
      <select bind:value={project} onchange={load}>
        <option value="">All projects</option>
        {#each projects as p (p)}
          <option value={p} title={p}>{folderName(p)}</option>
        {/each}
      </select>
    </label>
    <button type="button" class="btn" disabled={loading} onclick={load}>Refresh</button>
  </div>

  <ErrorNote message={error} />

  {#if records === null}
    {#if !error}<p class="muted">Loading…</p>{/if}
  {:else if records.length === 0}
    <p class="muted">{key || project ? "No calls match these filters." : "No calls yet."}</p>
  {:else}
    <div class="table-box">
      <table>
        <thead>
          <tr>
            <th class="w-time">Time</th>
            <th class="w-project">Project</th>
            <th class="w-key">Key</th>
            <th class="w-method">Method</th>
            <th>Path</th>
            <th class="w-status">Status</th>
          </tr>
        </thead>
        <tbody>
          {#each records as r, i (i)}
            <tr>
              <td class="nowrap muted">{localTime(r.at)}</td>
              <td class="cut" title={r.project}>{folderName(r.project)}</td>
              <td class="cut"><a href={keyHref(r.key)}>{r.key}</a></td>
              <td>{r.method}</td>
              <td class="path" title={r.path}>{r.path}</td>
              <td class="nowrap" class:error-text={r.refused || r.status >= 400}>{callStatusLabel(r)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="foot muted">
      {records.length === LIMIT ? `Showing the latest ${LIMIT} calls.` : `${records.length} calls.`}
    </p>
  {/if}
</section>

<style>
  .page {
    padding: 20px 24px;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 12px;
    flex-wrap: wrap;
  }
  .head h1 {
    flex-grow: 1;
  }
  label {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  select {
    font: inherit;
    max-width: 180px;
  }
  .table-box table {
    table-layout: fixed;
  }
  .nowrap {
    white-space: nowrap;
  }
  .path,
  .cut {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .w-time {
    width: 140px;
  }
  .w-project,
  .w-key {
    width: 18%;
  }
  .w-method {
    width: 60px;
  }
  .w-status {
    width: 96px;
  }
  .foot {
    margin: 0;
    font-size: 12px;
  }
</style>
