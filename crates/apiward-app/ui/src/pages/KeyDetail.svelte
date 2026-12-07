<script lang="ts">
  import { onMount } from "svelte";
  import {
    callLog,
    checkKeys,
    markOldKeyRevoked,
    openIssuePage,
    showKey,
    unlinkProject,
    type CallRecord,
    type CheckRecord,
    type KeyDetail,
  } from "../lib/api";
  import {
    callStatusLabel,
    clock,
    daysLabel,
    folderName,
    historyLabel,
    keyHref,
    lastCheckLabel,
    shortDate,
    shortPath,
  } from "../lib/format";
  import EditDialog from "../components/EditDialog.svelte";
  import ErrorNote from "../components/ErrorNote.svelte";
  import LinkDialog from "../components/LinkDialog.svelte";
  import RemoveDialog from "../components/RemoveDialog.svelte";
  import StatusBadge from "../components/StatusBadge.svelte";

  type DialogAction = "edit" | "remove" | "link";

  /** `dialog` comes from the route (`#/keys/{name}/edit` and so on). */
  let { name, dialog = null }: { name: string; dialog?: DialogAction | null } = $props();

  /** The links that open each dialog; focus returns to them on close. */
  const openers: Partial<Record<DialogAction, HTMLElement>> = $state({});

  let detail = $state<KeyDetail | null>(null);
  let calls = $state<CallRecord[]>([]);
  let loadError = $state<string | null>(null);
  let actionError = $state<string | null>(null);
  /** The action running now; buttons are disabled meanwhile. */
  let busy = $state<string | null>(null);
  /** Project path waiting for a second "Unlink" click. */
  let confirmUnlink = $state<string | null>(null);

  const projects = $derived(
    detail
      ? detail.meta.usages.flatMap((u) => (u.type === "project" ? [u.path] : []))
      : [],
  );
  const notes = $derived(
    detail ? detail.meta.usages.flatMap((u) => (u.type === "note" ? [u.text] : [])) : [],
  );
  const history = $derived(detail ? [...detail.meta.history].reverse() : []);

  async function load() {
    try {
      const [d, c] = await Promise.all([showKey(name), callLog({ key: name, limit: 20 })]);
      detail = d;
      calls = c;
      loadError = null;
    } catch (e) {
      loadError = String(e);
    }
  }

  /** Runs an action, then reloads the key. Errors stay in the page. */
  async function act(label: string, run: () => Promise<unknown>) {
    busy = label;
    actionError = null;
    try {
      await run();
      confirmUnlink = null;
      await load();
    } catch (e) {
      actionError = String(e);
    } finally {
      busy = null;
    }
  }

  function checkLabel(c: CheckRecord): string {
    const what = c.status === "ok" ? "OK" : c.status === "invalid" ? "Rejected" : "Check failed";
    return `${what} · ${lastCheckLabel(c.at)}`;
  }

  function callTime(iso: string): string {
    const d = new Date(iso);
    const now = new Date();
    return d.toDateString() === now.toDateString() ? clock(d) : `${shortDate(d, now)} ${clock(d)}`;
  }

  /** Closes a dialog: focus goes back to its opener, the route back to the key. */
  function closeDialog(action: DialogAction) {
    openers[action]?.focus();
    location.replace(keyHref(name));
  }

  // The app remounts this page for each key, so one load on mount is enough.
  onMount(load);
</script>

<section class="page">
  <a href="#/keys" class="back">‹ Keys</a>

  {#if loadError && !detail}
    <h1>{name}</h1>
    <ErrorNote message={loadError} />
    <div><button type="button" class="btn" onclick={load}>Try again</button></div>
  {:else if !detail}
    <h1>{name}</h1>
    <p class="muted">Loading…</p>
  {:else}
    {@const meta = detail.meta}
    {@const service = detail.view.service}
    <div class="title">
      <h1>{meta.name}</h1>
      <StatusBadge view={detail.view} oldKey={false} />
      <span class="muted" title="Last 4 characters of the key">…{meta.hint}</span>
    </div>

    {#if meta.old_key_pending}
      <div role="status" class="banner">
        <span class="grow">You rotated this key. Revoke the old key at {service}, then mark it done.</span>
        <button
          type="button"
          class="btn"
          disabled={busy !== null}
          onclick={() => act("open", () => openIssuePage(service))}>Open {service} key page</button
        >
        <button
          type="button"
          class="btn btn-primary"
          disabled={busy !== null}
          onclick={() => act("revoked", () => markOldKeyRevoked(name))}>Mark as revoked</button
        >
      </div>
    {/if}

    <div class="actions">
      <button type="button" class="btn" disabled={busy !== null} onclick={() => act("check", () => checkKeys(name))}>
        {busy === "check" ? "Checking…" : "Check now"}
      </button>
      <a href={keyHref(name, "rotate")} class="btn">Rotate key</a>
      <a bind:this={openers.link} href={keyHref(name, "link")} class="btn">Link a project</a>
      <a bind:this={openers.edit} href={keyHref(name, "edit")} class="btn">Edit</a>
      <a bind:this={openers.remove} href={keyHref(name, "remove")} class="btn btn-danger">Remove</a>
    </div>

    <ErrorNote message={actionError ?? loadError} />

    <div class="columns">
      <section class="col" aria-labelledby="h-details">
        <h2 id="h-details">Details</h2>
        <dl class="pairs">
          <dt>Issued</dt>
          <dd>{meta.issued_at}</dd>
          <dt>Expires</dt>
          <dd>
            {#if meta.expires_at}
              {meta.expires_at}{detail.view.days_left === null ? "" : ` (${daysLabel(detail.view.days_left)})`}
            {:else}
              <span class="muted">No expiry date</span>
            {/if}
          </dd>
          <dt>Memo</dt>
          <dd>{#if meta.memo}{meta.memo}{:else}<span class="muted">—</span>{/if}</dd>
          <dt>Key ends in</dt>
          <dd>…{meta.hint}</dd>
          <dt>Last check</dt>
          <dd>
            {#if meta.last_check}
              {checkLabel(meta.last_check)}
              {#if meta.last_check.status !== "ok" && meta.last_check.message}
                <div class="muted small">{meta.last_check.message}</div>
              {/if}
            {:else}
              <span class="muted">Not checked yet</span>
            {/if}
          </dd>
        </dl>

        <h2 class="later">History</h2>
        {#if history.length === 0}
          <p class="muted none">No history yet.</p>
        {:else}
          <ul class="history">
            {#each history as e, i (i)}
              {@const h = historyLabel(e)}
              <li>
                <span class="muted when" title={new Date(e.at).toLocaleString()}>{shortDate(new Date(e.at))}</span>
                <span class="kind">{h.kind}</span>
                <span class="detail">{h.detail}</span>
              </li>
            {/each}
          </ul>
        {/if}
      </section>

      <section class="col" aria-labelledby="h-projects">
        <h2 id="h-projects">Linked projects</h2>
        {#if projects.length === 0}
          <p class="muted none">No linked projects. <a href={keyHref(name, "link")}>Link a project</a></p>
        {:else}
          <ul class="box">
            {#each projects as p (p)}
              <li class="row">
                <span class="grow">{folderName(p)} <span class="muted" title={p}>{shortPath(p)}</span></span>
                {#if confirmUnlink === p}
                  <button
                    type="button"
                    class="btn-link danger"
                    disabled={busy !== null}
                    onclick={() => act("unlink", () => unlinkProject(name, p))}>Unlink {folderName(p)}</button
                  >
                  <button type="button" class="btn-link" onclick={() => (confirmUnlink = null)}>Cancel</button>
                {:else}
                  <button type="button" class="btn-link" disabled={busy !== null} onclick={() => (confirmUnlink = p)}
                    >Unlink</button
                  >
                {/if}
              </li>
            {/each}
          </ul>
        {/if}
        {#each notes as n, i (i)}
          <p class="muted small none">Also used: {n}</p>
        {/each}

        <h2 class="later">Recent calls</h2>
        {#if calls.length === 0}
          <p class="muted none">No calls yet.</p>
        {:else}
          <ul class="calls">
            {#each calls as c, i (i)}
              <li>
                <span class="muted">{callTime(c.at)}</span>
                <span class="path" title={c.project}>{c.method} {c.path}</span>
                <span class:error-text={c.refused || c.status >= 400}>{callStatusLabel(c)}</span>
              </li>
            {/each}
          </ul>
        {/if}
      </section>
    </div>

    {#if dialog === "edit"}
      <EditDialog {meta} onclose={() => closeDialog("edit")} ondone={load} />
    {:else if dialog === "link"}
      <LinkDialog {name} onclose={() => closeDialog("link")} ondone={load} />
    {:else if dialog === "remove"}
      <RemoveDialog
        {name}
        {projects}
        onclose={() => closeDialog("remove")}
        onremoved={() => (location.hash = "#/keys")}
      />
    {/if}
  {/if}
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
    align-self: flex-start;
  }
  .title {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .banner {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 12px;
    border: 1px solid var(--banner-border);
    background: var(--banner-bg);
    border-radius: 8px;
  }
  .grow {
    flex-grow: 1;
    min-width: 0;
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .columns {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 16px;
  }
  .col {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }
  .later {
    margin-top: 8px;
  }
  .pairs {
    display: grid;
    grid-template-columns: 90px 1fr;
    row-gap: 4px;
    margin: 0;
  }
  .pairs dt {
    color: var(--muted);
  }
  .pairs dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .small {
    font-size: 12px;
  }
  .none {
    margin: 0;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .history li {
    display: grid;
    grid-template-columns: 90px auto 1fr;
    column-gap: 6px;
    padding: 2px 0;
  }
  .history .detail {
    min-width: 0;
    overflow-wrap: anywhere;
    color: var(--muted);
  }
  .box {
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
  }
  .row + .row {
    border-top: 1px solid var(--row-border);
  }
  .danger {
    color: var(--danger-text);
    font-weight: 600;
  }
  .calls {
    font-size: 12px;
  }
  .calls li {
    display: grid;
    grid-template-columns: 88px 1fr auto;
    column-gap: 8px;
    padding: 2px 0;
  }
  .path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
