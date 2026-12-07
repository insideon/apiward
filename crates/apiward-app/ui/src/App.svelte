<script lang="ts">
  import { onMount } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { getWelcome, takePendingRoute } from "./lib/api";
  import { routeOf, type Route } from "./lib/format";
  import { overridesWelcome, reloadsOnFocus, screenOf, showsProblem } from "./lib/screen";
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
  /** `get_welcome`'s answer; `null` until it arrives, so Welcome never flashes. */
  let welcomed = $state<boolean | null>(null);
  /** A key's page was sent to the window (a notification click); it wins over Welcome. */
  let keyRouted = $state(false);
  /** Bumped to reload the page: on every navigate (even to the same route) and on focus. */
  let refresh = $state(0);
  const route: Route = $derived(routeOf(hash));
  const screen = $derived(screenOf(welcomed, keyRouted));
  /**
   * Remounts the page when the route, the daemon state or `refresh` changes.
   * A key's edit, link and remove dialogs open over its page, so those routes
   * keep it.
   */
  const pageKey = $derived(`${pageId(route, hash)}|${daemon.generation}|${refresh}`);

  function pageId(r: Route, h: string): string {
    if (r.page === "key" || r.page === "edit" || r.page === "link" || r.page === "remove") {
      return `key:${r.name}`;
    }
    return h;
  }

  /** A route sent to the window by the app (`navigate` or a pending route). */
  function go(next: string) {
    if (overridesWelcome(next)) keyRouted = true;
    refresh += 1;
    if (location.hash === next) {
      hash = next;
    } else {
      location.hash = next;
    }
  }

  /** Welcome's buttons: the user is welcomed (saved by Welcome itself). */
  function leaveWelcome(next: string) {
    welcomed = true;
    go(next);
  }

  onMount(() => {
    const onHash = () => (hash = location.hash);
    window.addEventListener("hashchange", onHash);
    if (!location.hash) history.replaceState(null, "", "#/keys");
    hash = location.hash;

    // Listen first, then pick up a route sent before the page loaded.
    const unlisteners: (() => void)[] = [];
    let stopped = false;
    const keep = (un: () => void) => {
      if (stopped) un();
      else unlisteners.push(un);
    };
    void listen<string>("navigate", (e) => {
      go(e.payload);
      // Already delivered; drop the copy kept for a page that was not loaded.
      void takePendingRoute().catch(() => {});
    }).then(keep);
    // Closing only hides the window: reload what it shows when it comes back.
    void listen("tauri://focus", () => {
      if (reloadsOnFocus(route)) refresh += 1;
    }).then(keep);
    void takePendingRoute()
      .then((r) => {
        if (r) go(r);
      })
      .catch(() => {});
    void getWelcome()
      .then((w) => (welcomed = w))
      .catch(() => (welcomed = true));

    return () => {
      stopped = true;
      window.removeEventListener("hashchange", onHash);
      for (const un of unlisteners) un();
    };
  });
</script>

{#if screen === "welcome"}
  <Welcome go={leaveWelcome} />
{:else if screen === "app"}
  <div class="layout">
    <Sidebar {route} />
    <main class="main">
      {#if showsProblem(daemon.problem, route)}
        <Problem message={daemon.problem ?? ""} />
      {:else}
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
      {/if}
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
