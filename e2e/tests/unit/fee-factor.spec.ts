import { createServer, type Server } from 'node:http';
import { test, expect } from '@playwright/test';
import { rpcRelay, type RpcRelay } from '../../src/faults.js';

// A unit check: the relay's fee multiplier against a local stand-in node. No world, no browser.
test.describe('relay feeFactor', () => {
  let node: Server;
  let relay: RpcRelay;
  const answers: Record<string, unknown> = {
    eth_gasPrice: '0x3b9aca00',
    eth_maxPriorityFeePerGas: '0x64',
    eth_feeHistory: { oldestBlock: '0x10', baseFeePerGas: ['0x10', '0x20'], gasUsedRatio: [0.5] },
    eth_blockNumber: '0x10',
  };

  test.beforeAll(async () => {
    node = createServer((req, res) => {
      const parts: Buffer[] = [];
      req.on('data', c => parts.push(c));
      req.on('end', () => {
        const j = JSON.parse(Buffer.concat(parts).toString('utf8'));
        const one = (c: { id: number; method: string }) => ({ jsonrpc: '2.0', id: c.id, result: structuredClone(answers[c.method]) });
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify(Array.isArray(j) ? j.map(one) : one(j)));
      });
    });
    await new Promise<void>(r => node.listen(0, '127.0.0.1', () => r()));
    const a = node.address();
    relay = await rpcRelay(`http://127.0.0.1:${typeof a === 'object' && a ? a.port : 0}`);
  });
  test.afterAll(async () => { await relay.close(); await new Promise<void>(r => node.close(() => r())); });

  const call = async (body: unknown) => (await fetch(relay.url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })).json();

  test('multiplies fee answers, single and batched, and nothing else', async () => {
    relay.set({ feeFactor: 4 });
    expect((await call({ jsonrpc: '2.0', id: 1, method: 'eth_gasPrice', params: [] })).result).toBe('0xee6b2800');
    const batch = await call([
      { jsonrpc: '2.0', id: 1, method: 'eth_maxPriorityFeePerGas', params: [] },
      { jsonrpc: '2.0', id: 2, method: 'eth_feeHistory', params: ['0x2', 'latest', []] },
    ]);
    expect(batch[0].result).toBe('0x190');
    expect(batch[1].result.baseFeePerGas).toEqual(['0x40', '0x80']);
    expect(batch[1].result.oldestBlock).toBe('0x10');
    expect((await call({ jsonrpc: '2.0', id: 3, method: 'eth_blockNumber', params: [] })).result).toBe('0x10');
  });

  test('clear() brings the fork quotes back', async () => {
    relay.set({ feeFactor: 4 });
    relay.clear();
    expect((await call({ jsonrpc: '2.0', id: 1, method: 'eth_gasPrice', params: [] })).result).toBe('0x3b9aca00');
  });
});
