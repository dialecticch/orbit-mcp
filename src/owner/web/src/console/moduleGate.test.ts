import {describe, expect, it} from 'vitest';
import {moduleGateFrom} from './moduleGate';

describe('the module gate tells three answers apart', () => {
  // The server saying "I could not ask the chain" is not the same as "still loading": the settings panes must not
  // render as though the Safe were configured.
  it('a server that could not ask the chain is unreadable, never a verdict', () => {
    expect(moduleGateFrom(null)).toBe('unreadable');
  });

  it('a machine missing from the reply is unreadable too', () => {
    // We asked and got no answer about this Safe. That is not being told no.
    expect(moduleGateFrom(undefined)).toBe('unreadable');
  });

  it('a definite answer is passed through unchanged, both ways', () => {
    // `false` must survive: it is the one answer no retry can change, and a
    // nullish-coalescing bug here would turn "not set up" into "try again".
    expect(moduleGateFrom(false)).toBe(false);
    expect(moduleGateFrom(true)).toBe(true);
  });
});
