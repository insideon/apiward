<script lang="ts">
  import { onMount } from "svelte";
  import { getSettings, listKeys, stats, type KeyView } from "../lib/api";
  import {
    ageLabel,
    callsToday,
    daysLabel,
    filterKeys,
    keyHref,
    lastCheckLabel,
    sortKeys,
    type SortColumn,
    type SortDir,
  } from "../lib/format";
  import { reportProblem } from "../lib/problem.svelte";
  import SortHeader from "../components/SortHeader.svelte";
  import StatusBadge from "../components/StatusBadge.svelte";

  let keys = $state<KeyView[] | null>(null);
  let query = $state("");
  let sort = $state<SortColumn>("status");
  let dir = $state<SortDir>("asc");
  let summary = $state<string | null>(null);

  const shown = $derived(keys ? sortKeys(filterKeys(keys, query), sort, dir) : []);

  function onsort(column: SortColumn) {
    if (sort === column) {
      dir = dir === "asc" ? "desc" : "asc";
    } else {
      sort = column;
      dir = "asc";
    }
  }

  async function loadSummary(names: string[]) {
    // The footer is extra: if stats or settings fail, leave it out.
    try {
      const [s, settings] = await Promise.all([stats(8), getSettings()]);
      const today = callsToday(s, names);
      const checks = settings.auto_check
        ? "Keys are checked once a day."
        : "Automatic checks are off.";
      summary = today
        ? `${today.calls} calls today · ${today.unusual ? "unusual" : "normal"}. ${checks}`
        : checks;
    } catch {
      summary = null;
    }
  }

  onMount(async () => {
    try {
      keys = await listKeys();
    } catch (e) {
      reportProblem(String(e));
      return;
    }
    void loadSummary(keys.map((k) => k.name));
  });
</script>

<section class="page">
  <div class="head">
    <h1>Keys</h1>
    {#if keys && keys.length > 0}
      <label class="search">
        <svg aria-hidden="true" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4"
          ><circle cx="11" cy="11" r="7"></circle><path d="M20 20l-4-4"></path></svg
        >
        <input type="search" placeholder="Search keys" aria-label="Search keys" bind:value={query} />
      </label>
    {/if}
  </div>

  {#if keys === null}
    <p class="muted">Loading…</p>
  {:else if keys.length === 0}
    <div class="empty">
      <p>No keys yet. Add your first key.</p>
      <a href="#/add" class="btn btn-primary">Add key</a>
    </div>
  {:else}
    <div class="table-box">
      <table>
        <thead>
          <tr>
            <SortHeader label="Name" column="name" {sort} {dir} {onsort} />
            <SortHeader label="Service" column="service" {sort} {dir} {onsort} />
            <SortHeader label="Status" column="status" {sort} {dir} {onsort} />
            <SortHeader label="Expires" column="expires" {sort} {dir} {onsort} />
            <SortHeader label="Age" column="age" {sort} {dir} {onsort} />
            <SortHeader label="Projects" column="projects" {sort} {dir} {onsort} />
            <SortHeader label="Last check" column="last_check" {sort} {dir} {onsort} />
          </tr>
        </thead>
        <tbody>
          {#each shown as k (k.name)}
            <tr>
              <td class="name"><a href={keyHref(k.name)}>{k.name}</a></td>
              <td>{k.service}</td>
              <td><StatusBadge view={k} /></td>
              <td class:muted={k.days_left === null}>
                {k.days_left === null ? "—" : daysLabel(k.days_left)}
              </td>
              <td>{ageLabel(k.age_days)}</td>
              <td>{k.projects}</td>
              <td class="muted">{lastCheckLabel(k.last_check)}</td>
            </tr>
          {:else}
            <tr><td colspan="7" class="muted">No keys match “{query.trim()}”.</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if summary}
      <p class="foot muted">{summary}</p>
    {/if}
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
    min-height: 28px;
  }
  .head h1 {
    flex-grow: 1;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    box-sizing: border-box;
    padding: 0 10px;
    border: 1px solid var(--control-border);
    border-radius: 7px;
    color: var(--muted);
    width: 200px;
  }
  .search:focus-within {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }
  .search input {
    border: 0;
    outline: 0;
    font: inherit;
    width: 100%;
    background: transparent;
    color: var(--text);
  }
  .name a {
    font-weight: 600;
    color: var(--text);
    text-decoration: none;
  }
  .name a:hover {
    text-decoration: underline;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 10px;
    padding: 24px 0;
  }
  .empty p {
    margin: 0;
  }
  .foot {
    margin: 0;
    font-size: 12px;
  }
</style>
