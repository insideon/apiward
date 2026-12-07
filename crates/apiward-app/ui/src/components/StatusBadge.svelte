<script lang="ts">
  import type { KeyView } from "../lib/api";
  import { badgeOf } from "../lib/format";

  let { view, oldKey = true }: { view: KeyView; oldKey?: boolean } = $props();
  const badge = $derived(badgeOf(view, { oldKey }));
</script>

<span class="badge tone-{badge.tone}">{badge.text}</span>
