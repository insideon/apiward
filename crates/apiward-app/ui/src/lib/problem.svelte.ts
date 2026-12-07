// Whether the daemon can be reached. A page whose `list_keys` call fails
// reports the error here and the whole window shows the Problem screen.
// Holds error messages only; the webview never receives key values.
export const daemon = $state<{ problem: string | null; generation: number }>({
  problem: null,
  generation: 0,
});

export function reportProblem(message: string): void {
  daemon.problem = message;
}

/** The daemon answered again: hide the Problem screen and reload the page. */
export function clearProblem(): void {
  daemon.problem = null;
  daemon.generation += 1;
}
