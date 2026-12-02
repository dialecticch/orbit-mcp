import { test, expect } from '@playwright/test';
import { scrub } from '../../src/scrub.js';

// A unit check: no world, no browser.
test.describe('scrub', () => {
  const env = {
    ORBIT_E2E_RPC_BASE: 'https://base.example-provider.invalid/v2/k3yABC123',
    ORBIT_E2E_RPC_MAINNET: 'wss://eth.example-provider.invalid/secretpath',
  } as NodeJS.ProcessEnv;

  test('replaces the RPC variables wherever they sit', () => {
    const s = scrub(`fork failed: ${env.ORBIT_E2E_RPC_BASE} (retry) and ${env.ORBIT_E2E_RPC_MAINNET}`, env);
    expect(s).toBe('fork failed: <rpc> (retry) and <rpc>');
    expect(s).not.toContain('k3yABC123');
    expect(s).not.toContain('secretpath');
  });

  test('replaces any non-loopback http(s) URL, also one no variable names', () => {
    expect(scrub('see https://rpc.other.invalid/abc?key=zz, then "http://10.0.0.2:8545/x"', {})).toBe('see <rpc>, then "<rpc>"');
  });

  test('keeps loopback URLs, plain text and an empty environment', () => {
    const t = 'page at http://127.0.0.1:5123/#token=x, http://localhost:9/ and http://[::1]:80/a; nothing else';
    expect(scrub(t, {})).toBe(t);
    expect(scrub('Your agent’s wallet is funded.', { ORBIT_E2E_RPC_BASE: '' })).toBe('Your agent’s wallet is funded.');
  });

  test('a loopback-looking host that is not loopback is still replaced', () => {
    expect(scrub('http://127.0.0.1.evil.invalid/k and https://localhost.example.invalid/k', {})).toBe('<rpc> and <rpc>');
  });
});
