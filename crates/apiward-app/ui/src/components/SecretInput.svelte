<script lang="ts">
  // The only field that takes a key value. The value stays in the input
  // element: it is read once, on submit, into a local variable that goes
  // straight to the parent's `submit` callback. Nothing derived from it is
  // kept in state, logged, stored or shown. The parent calls `clear()` as soon
  // as its `invoke` returns, whether it succeeded or failed.
  import { onDestroy } from "svelte";

  let {
    id,
    submit,
    disabled = false,
  }: {
    id: string;
    submit: (secret: string) => void | Promise<void>;
    disabled?: boolean;
  } = $props();

  // The element only, never its value.
  let input = $state<HTMLInputElement>();

  /** Hands the typed value to the parent. Call from the form's submit handler. */
  export function send(): void | Promise<void> {
    if (!input) return;
    const secret = input.value;
    return submit(secret);
  }

  /** Empties the field. */
  export function clear(): void {
    if (input) input.value = "";
  }

  export function focus(): void {
    input?.focus();
  }

  onDestroy(clear);
</script>

<div class="field">
  <input
    bind:this={input}
    {id}
    class="input"
    type="password"
    autocomplete="off"
    autocorrect="off"
    autocapitalize="off"
    spellcheck="false"
    data-1p-ignore
    data-lpignore="true"
    required
    {disabled}
    aria-describedby="{id}-hint"
  />
  <p id="{id}-hint" class="hint">
    Paste it here. apiward clears it from the clipboard. apiward never asks for a key in a notification or pop-up.
  </p>
</div>

<style>
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .hint {
    margin: 0;
    color: var(--muted);
    font-size: 12px;
  }
</style>
