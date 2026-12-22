import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { expect, test } from '@playwright/test';
import { rpcRelay } from '../../src/faults.js';
import { stampLines } from '../../src/procs.js';

const TIME = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z /;
const ask = (url: string, method: string) => fetch(url, { method: 'POST', body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params: ['0xabc'] }) });

test.describe('the logs say when', () => {
  test('each fault gets one line with its time and method, never its params; an answered request gets none', async () => {
    const chain = createServer((_q, r) => r.end('{"jsonrpc":"2.0","id":1,"result":"0x1"}'));
    await new Promise<void>(r => chain.listen(0, '127.0.0.1', () => r()));
    const lines: string[] = [];
    const relay = await rpcRelay(`http://127.0.0.1:${(chain.address() as AddressInfo).port}`, 1, l => lines.push(l));
    try {
      expect((await ask(relay.url, 'eth_chainId')).status).toBe(200);
      expect(lines).toEqual([]);
      relay.set({ rateDrop: 1 });
      await expect(ask(relay.url, 'eth_getBalance')).rejects.toThrow();
      relay.set({ rateDrop: 0, rate429: 1 });
      expect((await ask(relay.url, 'eth_call')).status).toBe(429);
      relay.clear();
      chain.closeAllConnections();
      await new Promise<void>(r => chain.close(() => r()));
      expect((await ask(relay.url, 'eth_getCode')).status).toBe(502);
      expect(lines.map(l => l.replace(TIME, ''))).toEqual(['connection cut on purpose: eth_getBalance', 'answered 429 on purpose: eth_call', 'no answer from the chain: eth_getCode']);
      for (const l of lines) expect(l).toMatch(TIME);
      expect(relay.injected).toEqual([{ method: 'eth_getBalance', kind: 'drop' }, { method: 'eth_call', kind: '429' }]);
    } finally { await relay.close(); if (chain.listening) chain.close(); }
  });

  test('a line without a time gets one, a line with its own keeps it, and a line split in two stays one', async () => {
    const s = stampLines(() => 'NOW');
    let out = '';
    s.on('data', d => { out += d; });
    s.write('Error: it en');
    s.write('ded\n\n2026-01-02T03:04:05.6Z  WARN own time\n\x1b[2m2026-01-02T03:04:05.6Z\x1b[0m coloured\nlast');
    await new Promise<void>(r => { s.on('end', () => r()); s.end(); });
    expect(out).toBe('NOW Error: it ended\n\n2026-01-02T03:04:05.6Z  WARN own time\n\x1b[2m2026-01-02T03:04:05.6Z\x1b[0m coloured\nNOW last');
  });
});
