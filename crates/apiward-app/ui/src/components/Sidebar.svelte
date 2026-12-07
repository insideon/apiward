<script lang="ts">
  import type { Route } from "../lib/format";

  let { route }: { route: Route } = $props();

  const section = $derived(
    route.page === "log" ? "log" : route.page === "settings" ? "settings" : route.page === "add" ? "add" : "keys",
  );
</script>

<nav aria-label="Main">
  <a href="#/keys" class="item" class:active={section === "keys"} aria-current={section === "keys" ? "page" : undefined}>
    <svg aria-hidden="true" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
      ><circle cx="8" cy="15" r="4"></circle><path d="M11 12l9-9M17 6l3 3M15 8l2 2"></path></svg
    >Keys
  </a>
  <a href="#/log" class="item" class:active={section === "log"} aria-current={section === "log" ? "page" : undefined}>
    <svg aria-hidden="true" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
      ><path d="M4 6h16M4 12h16M4 18h10"></path></svg
    >Call log
  </a>
  <a
    href="#/settings"
    class="item"
    class:active={section === "settings"}
    aria-current={section === "settings" ? "page" : undefined}
  >
    <svg aria-hidden="true" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
      ><circle cx="12" cy="12" r="3"></circle><path d="M12 2v3M12 19v3M2 12h3M19 12h3M5 5l2 2M17 17l2 2M5 19l2-2M17 7l2-2"
      ></path></svg
    >Settings
  </a>
  <div class="spacer"></div>
  <a href="#/add" class="add" aria-current={section === "add" ? "page" : undefined}>+ Add key</a>
</nav>

<style>
  nav {
    width: 190px;
    flex-shrink: 0;
    box-sizing: border-box;
    background: var(--sidebar-bg);
    border-right: 1px solid var(--sidebar-border);
    padding: 14px 10px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 10px;
    border-radius: 6px;
    color: var(--text);
    text-decoration: none;
  }
  .item:hover {
    color: var(--text);
  }
  .active {
    background: var(--nav-active);
    font-weight: 600;
  }
  .spacer {
    flex-grow: 1;
  }
  .add {
    display: flex;
    align-items: center;
    justify-content: center;
    height: 32px;
    border-radius: 7px;
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 600;
    text-decoration: none;
  }
  .add:hover {
    color: var(--on-accent);
  }
</style>
