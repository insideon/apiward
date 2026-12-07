<script lang="ts">
  import { onMount } from "svelte";
  import {
    getLaunchAtLogin,
    getSettings,
    setLaunchAtLogin,
    setSettings,
    type Settings,
  } from "../lib/api";
  import ErrorNote from "../components/ErrorNote.svelte";

  type NotifyKey = keyof Settings["notify"];

  const NOTIFY: { key: NotifyKey; label: string }[] = [
    { key: "expiry", label: "Expiry reminders" },
    { key: "rejected", label: "Rejected keys" },
    { key: "rate_limit", label: "Rate limits" },
    { key: "unusual", label: "Unusual call volume" },
  ];

  let settings = $state<Settings | null>(null);
  /** `undefined` while loading, `null` when apiward is not installed. */
  let login = $state<boolean | null | undefined>(undefined);
  let loginError = $state<string | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);

  onMount(async () => {
    try {
      settings = await getSettings();
    } catch (e) {
      error = String(e);
    }
    try {
      login = await getLaunchAtLogin();
    } catch (e) {
      loginError = String(e);
      login = null;
    }
  });

  async function save(next: Settings, undo: () => void) {
    busy = true;
    try {
      await setSettings(next);
      error = null;
    } catch (e) {
      undo();
      error = String(e);
    } finally {
      busy = false;
    }
  }

  function toggleNotify(key: NotifyKey, on: boolean) {
    if (!settings) return;
    const before = settings;
    const next = { ...before, notify: { ...before.notify, [key]: on } };
    settings = next;
    void save(next, () => (settings = before));
  }

  function toggleAuto(on: boolean) {
    if (!settings) return;
    const before = settings;
    const next = { ...before, auto_check: on };
    settings = next;
    void save(next, () => (settings = before));
  }

  async function toggleLogin(on: boolean) {
    const before = login;
    login = on;
    busy = true;
    try {
      await setLaunchAtLogin(on);
      error = null;
    } catch (e) {
      login = before;
      error = String(e);
    } finally {
      busy = false;
    }
  }
</script>

<section class="page">
  <h1>Settings</h1>

  <ErrorNote message={error} />

  <h2>General</h2>
  <div class="group">
    <label class="row">
      <input
        type="checkbox"
        role="switch"
        checked={login === true}
        disabled={login === undefined || login === null || busy}
        onchange={(e) => toggleLogin(e.currentTarget.checked)}
      />
      <span>Open at login</span>
    </label>
    {#if login === null && !loginError}
      <p class="small-note">Available after installing apiward</p>
    {/if}
    {#if loginError}
      <p class="small-note" role="alert">{loginError}</p>
    {/if}
  </div>

  <h2>Notifications</h2>
  <div class="group">
    {#each NOTIFY as n (n.key)}
      <label class="row">
        <input
          type="checkbox"
          role="switch"
          checked={settings?.notify[n.key] ?? false}
          disabled={settings === null || busy}
          onchange={(e) => toggleNotify(n.key, e.currentTarget.checked)}
        />
        <span>{n.label}</span>
      </label>
    {/each}
  </div>

  <h2>Checks</h2>
  <div class="group">
    <label class="row">
      <input
        type="checkbox"
        role="switch"
        checked={settings?.auto_check ?? false}
        disabled={settings === null || busy}
        onchange={(e) => toggleAuto(e.currentTarget.checked)}
      />
      <span>Check all keys once a day</span>
    </label>
  </div>
</section>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 20px 24px;
    max-width: 560px;
  }
  h2 {
    margin-top: 10px;
  }
  .group {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
</style>
