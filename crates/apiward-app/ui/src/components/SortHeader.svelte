<script lang="ts">
  import type { SortColumn, SortDir } from "../lib/format";

  let {
    label,
    column,
    sort,
    dir,
    onsort,
  }: {
    label: string;
    column: SortColumn;
    sort: SortColumn;
    dir: SortDir;
    onsort: (column: SortColumn) => void;
  } = $props();

  const active = $derived(sort === column);
  const ariaSort = $derived(active ? (dir === "asc" ? "ascending" : "descending") : "none");
</script>

<th aria-sort={ariaSort}>
  <button type="button" class="sort" onclick={() => onsort(column)}>
    {label}<span class="arrow" aria-hidden="true">{active ? (dir === "asc" ? "▲" : "▼") : ""}</span>
  </button>
</th>

<style>
  .sort {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    border: 0;
    padding: 0;
    background: none;
    color: inherit;
    font: inherit;
    font-weight: 600;
    cursor: default;
  }
  .arrow {
    font-size: 8px;
    min-width: 8px;
  }
</style>
