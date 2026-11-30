/**
 * What `health_check`'s `module_enabled` means for one Safe's settings panes, as three answers rather than two.
 * `null` means the chain could not be asked (a failed read); `false` means the Safe was never set up for the agent,
 * which no retry can change. `undefined` is loading and nothing else.
 */
export type ModuleGate = boolean | 'unreadable' | undefined;

/**
 * A machine missing from the reply entirely is also `unreadable`: we asked and
 * got no answer about this Safe, which is not the same as being told no.
 */
export function moduleGateFrom(reported: boolean | null | undefined): ModuleGate {
  return reported ?? 'unreadable';
}
