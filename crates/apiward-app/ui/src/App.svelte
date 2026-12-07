<script lang="ts">
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { takePendingRoute } from "./lib/api";
  import { routeOf, type Route } from "./lib/format";
  import { daemon } from "./lib/problem.svelte";
  import Sidebar from "./components/Sidebar.svelte";
  import Placeholder from "./components/Placeholder.svelte";
  import Keys from "./pages/Keys.svelte";
  import KeyDetail from "./pages/KeyDetail.svelte";
  import CallLog from "./pages/CallLog.svelte";
  import Problem from "./pages/Problem.svelte";

  let hash = $state(location.hash);
  const route: Route = $derived(routeOf(hash));
  /** Remounts the page when the route or the daemon state changes. */
  const pageKey = $derived(`${hash}|${daemon.generation}`);

  function go(next: string) {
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
      .then((r) => {
        if (r) go(r);
      })
      .catch(() => {});

    return () => {
      stopped = true;
      window.removeEventListener("hashchange", onHash);
      unlisten?.();
    };
  });
</script>

{#if daemon.problem !== null}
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
        {:else if route.page === "log"}
          <CallLog />
        {:else if route.page === "settings"}
          <Placeholder title="Settings" />
        {:else if route.page === "add"}
          <Placeholder title="Add a key" />
        {:else if route.page === "rotate"}
          <Placeholder title="Rotate key" keyName={route.name} />
        {:else if route.page === "link"}
          <Placeholder title="Link a project" keyName={route.name} />
        {:else if route.page === "edit"}
          <Placeholder title="Edit key" keyName={route.name} />
        {:else if route.page === "remove"}
          <Placeholder title="Remove key" keyName={route.name} />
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
