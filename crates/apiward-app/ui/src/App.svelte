<script lang="ts">
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { getWelcome, takePendingRoute } from "./lib/api";
  import { routeOf, type Route } from "./lib/format";
  import { daemon } from "./lib/problem.svelte";
  import Sidebar from "./components/Sidebar.svelte";
  import Keys from "./pages/Keys.svelte";
  import KeyDetail from "./pages/KeyDetail.svelte";
  import CallLog from "./pages/CallLog.svelte";
  import AddKey from "./pages/AddKey.svelte";
  import RotateKey from "./pages/RotateKey.svelte";
  import Problem from "./pages/Problem.svelte";
  import Settings from "./pages/Settings.svelte";
  import Welcome from "./pages/Welcome.svelte";

  let hash = $state(location.hash);
  /** The first-run screen, shown over the window until it is dealt with. */
  let welcome = $state(false);
  let navigated = false;
  const route: Route = $derived(routeOf(hash));
  /**
   * Remounts the page when the route or the daemon state changes. A key's
   * edit, link and remove dialogs open over its page, so those routes keep it.
   */
  const pageKey = $derived(`${pageId(route, hash)}|${daemon.generation}`);

  function pageId(r: Route, h: string): string {
    if (r.page === "key" || r.page === "edit" || r.page === "link" || r.page === "remove") {
      return `key:${r.name}`;
    }
    return h;
  }

  function go(next: string) {
    // A route sent to the window (a notification click) wins over Welcome.
    welcome = false;
    navigated = true;
    if (location.hash === next) {
      hash = next;
    } else {
      location.hash = next;
    }
  }

  onMount(() => {
    const onHash = () => (hash = location.hash);
    window.addEventListener("hashchange", onHash);
    if (!location.hash) history.replaceState(null, "", "#/keys");
    hash = location.hash;

    // Listen first, then pick up a route sent before the page loaded.
    let unlisten: (() => void) | null = null;
    let stopped = false;
    void listen<string>("navigate", (e) => {
      go(e.payload);
      // Already delivered; drop the copy kept for a page that was not loaded.
      void takePendingRoute().catch(() => {});
    }).then((un) => {
      if (stopped) un();
      else unlisten = un;
    });
    void takePendingRoute()
      .then(async (r) => {
        if (r) {
          go(r);
          return;
        }
        if (!(await getWelcome()) && !navigated) welcome = true;
      })
      .catch(() => {});

    return () => {
      stopped = true;
      window.removeEventListener("hashchange", onHash);
      unlisten?.();
    };
  });
</script>

{#if welcome}
  <Welcome {go} />
{:else if daemon.problem !== null}
  <Problem message={daemon.problem} />
{:else}
  <div class="layout">
    <Sidebar {route} />
    <main class="main">
      {#key pageKey}
        {#if route.page === "keys"}
          <Keys />
        {:else if route.page === "key"}
          <KeyDetail name={route.name} />
        {:else if route.page === "edit" || route.page === "link" || route.page === "remove"}
          <KeyDetail name={route.name} dialog={route.page} />
        {:else if route.page === "log"}
          <CallLog />
        {:else if route.page === "settings"}
          <Settings />
        {:else if route.page === "add"}
          <AddKey />
        {:else if route.page === "rotate"}
          <RotateKey name={route.name} />
        {/if}
      {/key}
    </main>
  </div>
{/if}

<style>
  .layout {
    display: flex;
    height: 100%;
  }
  .main {
    flex-grow: 1;
    min-width: 0;
    overflow: auto;
  }
</style>
