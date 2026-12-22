import { expect, test } from '@playwright/test';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { oneAtATime, upstreamProxy } from '../../src/upstream.js';

/** A stand-in on loopback: `answer` decides each request. Records what it was asked and how many were open at once. */
async function standIn(answer: (call: any, n: number) => { status?: number; result?: unknown; error?: unknown; ms?: number }) {
  const asked: any[] = []; let open = 0, most = 0;
  const server: Server = createServer((req, res) => {
    let body = '';
    req.on('data', c => { body += c; });
    req.on('end', async () => {
      const call = JSON.parse(body); asked.push(call); open++; most = Math.max(most, open);
      const a = answer(call, asked.length);
      await new Promise(r => setTimeout(r, a.ms ?? 0));
      open--;
      res.writeHead(a.status ?? 200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ jsonrpc: '2.0', id: call.id, ...(a.error ? { error: a.error } : { result: a.result ?? '0x1' }) }));
    });
  });
  await new Promise<void>(r => server.listen(0, '127.0.0.1', () => r()));
  return { url: `http://127.0.0.1:${(server.address() as { port: number }).port}`, asked, most: () => most, close: () => { server.closeAllConnections(); server.close(); } };
}
const send = async (url: string, method: string, params: unknown[], id = 7, signal?: AbortSignal) => {
  const r = await fetch(url, { method: 'POST', body: JSON.stringify({ jsonrpc: '2.0', id, method, params }), signal });
  return { status: r.status, json: await r.json().catch(() => null) as any };
};
const A = '0x00000000000000000000000000000000000000Aa';

test('the door lets one request through at a time, in order, and answers each with its own', async () => {
  const chain = await standIn(c => ({ result: c.params[0], ms: 10 }));
  const door = await oneAtATime(chain.url);
  const got = await Promise.all(Array.from({ length: 12 }, (_, i) => send(door.url, 'eth_call', [i], i)));
  expect(got.map(g => [g.json.id, g.json.result])).toEqual(Array.from({ length: 12 }, (_, i) => [i, i]));
  expect(chain.most()).toBe(1);
  expect(chain.asked.map(c => c.params[0]).sort((a, b) => a - b)).toEqual(Array.from({ length: 12 }, (_, i) => i));
  await door.close(); chain.close();
});

test('whoever gives up waiting does not let a second request in beside the first', async () => {
  const chain = await standIn(c => ({ ms: c.method === 'slow' ? 300 : 0 }));
  const door = await oneAtATime(chain.url);
  const gone = send(door.url, 'slow', [], 1, AbortSignal.timeout(50)).catch(() => 'gone');
  await new Promise(r => setTimeout(r, 20));
  const after = send(door.url, 'next', []);
  expect(await gone).toBe('gone');
  expect((await after).status).toBe(200);
  expect(chain.most()).toBe(1);
  await door.close(); chain.close();
});

test('a chain that never answers still shows as silent, with the request it is on', async () => {
  const chain = await standIn(() => ({ ms: 60_000 }));
  const door = await oneAtATime(chain.url);
  await expect(send(door.url, 'eth_call', [], 1, AbortSignal.timeout(100))).rejects.toThrow();
  await expect(send(door.url, 'evm_mine', [], 2, AbortSignal.timeout(100))).rejects.toThrow();
  expect(door.report()).toContain('on eth_call');
  await door.close(); chain.close();
});

test('state reads at the block are asked once; other blocks and other calls go through each time', async () => {
  const provider = await standIn(() => ({ result: '0x5' }));
  const up = await upstreamProxy(provider.url);
  await up.preload(16, join(mkdtempSync(join(tmpdir(), 'known-')), 'none.json'));
  await Promise.all([1, 2, 3].map(i => send(up.url, 'eth_getBalance', [A, '0x10'], i)));
  expect(provider.asked.length).toBe(1);
  await send(up.url, 'eth_getBalance', [A, '0xf']); await send(up.url, 'eth_getBalance', [A, '0xf']);
  await send(up.url, 'eth_getBalance', [A, 'latest']); await send(up.url, 'eth_getLogs', [{}]); await send(up.url, 'eth_getLogs', [{}]);
  expect(provider.asked.length).toBe(6);
  await up.close(); provider.close();
});

test('a refusal is asked again', async () => {
  let refuse = 1;
  const provider = await standIn(() => refuse-- > 0 ? { status: 429, error: { code: -32005, message: 'slow down' } } : { result: '0x9' });
  const up = await upstreamProxy(provider.url);
  await up.preload(16, join(mkdtempSync(join(tmpdir(), 'known-')), 'none.json'));
  expect((await send(up.url, 'eth_getBalance', [A, '0x10'])).json.result).toBe('0x9');
  await up.close(); provider.close();
});

test('a refusal inside an answer is passed on with the asker\'s id, and never kept', async () => {
  let refuse = 1;
  const provider = await standIn(() => refuse-- > 0 ? { error: { code: -32000, message: 'missing trie node' } } : { result: '0x9' });
  const up = await upstreamProxy(provider.url);
  await up.preload(16, join(mkdtempSync(join(tmpdir(), 'known-')), 'none.json'));
  const refused = await send(up.url, 'eth_getCode', [A, '0x10'], 42);
  expect(refused.json).toMatchObject({ id: 42, error: { message: 'missing trie node' } });
  expect((await send(up.url, 'eth_getCode', [A, '0x10'], 43)).json).toMatchObject({ id: 43, result: '0x9' });
  await up.close(); provider.close();
});

test('one read ends within 45 s, all its tries included', async () => {
  test.setTimeout(80_000);
  const provider = await standIn(() => ({ status: 429, error: { code: -32005, message: 'slow down' } }));
  const up = await upstreamProxy(provider.url);
  const t = Date.now();
  expect((await send(up.url, 'eth_getLogs', [{}])).status).toBe(429);
  expect(Date.now() - t).toBeLessThan(46_000);
  expect(provider.asked.length).toBeGreaterThan(3);
  await up.close(); provider.close();
});

test('what two runs needed is loaded at the next run\'s own block; one run\'s new wallets are dropped', async () => {
  const known = join(mkdtempSync(join(tmpdir(), 'known-')), 'base.json');
  const run = async (block: number, wallet: string) => {
    const provider = await standIn(() => ({ result: '0x1' }));
    const up = await upstreamProxy(provider.url);
    await up.preload(block, known);
    const before = provider.asked.map(c => c.params);
    const at = `0x${block.toString(16)}`;
    await send(up.url, 'eth_getStorageAt', [A, '0x0000000000000000000000000000000000000000000000000000000000000009', at]);
    await send(up.url, 'eth_getBalance', [wallet, at]);
    up.remember(known); await up.close(); provider.close();
    return before;
  };
  expect(await run(16, '0x01')).toEqual([]);
  expect(await run(17, '0x02')).toEqual([]);
  expect(await run(18, '0x03')).toEqual([[A.toLowerCase(), '0x9', '0x12']]);
  expect(Object.keys(JSON.parse(readFileSync(known, 'utf8'))).length).toBe(2);
});

test('a read that is not answered beforehand stops the run before it starts', async () => {
  const known = join(mkdtempSync(join(tmpdir(), 'known-')), 'base.json');
  writeFileSync(known, JSON.stringify({ [JSON.stringify(['eth_getBalance', A.toLowerCase()])]: 2 }));
  const provider = await standIn(() => ({ error: { code: -32000, message: 'missing trie node' } }));
  const up = await upstreamProxy(provider.url);
  await expect(up.preload(16, known)).rejects.toThrow('1 of 1 chain reads were not answered beforehand');
  await up.close(); provider.close();
});
