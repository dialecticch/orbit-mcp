import { mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { createServer, request as httpRequest, type Server } from 'node:http';
import type { Socket } from 'node:net';
import { dirname } from 'node:path';

/** The two loopback pieces around a test chain: `upstreamProxy` (what it forks from) and `oneAtATime` (its door). */

async function listen(server: Server): Promise<{ url: string; close(): Promise<void> }> {
  const sockets = new Set<Socket>();
  server.on('connection', s => { sockets.add(s); s.on('close', () => sockets.delete(s)); });
  await new Promise<void>(r => server.listen(0, '127.0.0.1', () => r()));
  const addr = server.address();
  const port = typeof addr === 'object' && addr ? addr.port : 0;
  return { url: `http://127.0.0.1:${port}`, close: () => new Promise<void>(r => { for (const s of sockets) s.destroy(); server.close(() => r()); }) };
}

interface Call { jsonrpc?: string; id?: unknown; method: string; params?: unknown[] }
interface Answer { status: number; type: string; body: Buffer }

/** State reads: the block is their last parameter, so at one fixed block their answer never changes. */
const STATE = new Set(['eth_getBalance', 'eth_getCode', 'eth_getStorageAt', 'eth_getTransactionCount']);

/**
 * The fork's own upstream, behind a loopback proxy: anvil is given only
 * `http://127.0.0.1:<port>`, so the upstream URL (which may carry a provider
 * key) never appears on anvil's command line, in its log, in its errors or in
 * anything Orbit or the page shows. The URL lives only in this test process.
 * A failed upstream call answers 502 with a plain body that names nothing.
 *
 * It also keeps a public provider's limits out of the test: state reads at the
 * fork's block are asked once and kept, few requests are open at a time, and a
 * refused one (429, 5xx, no connection) is asked again later. An answer is
 * never made up: what the provider doesn't answer stays unanswered.
 */
export interface UpstreamProxy {
  url: string;
  /** Load, before the chain starts, every state read earlier runs needed (`known`: the file that lists them). Fails if one isn't answered. */
  preload(block: number, known: string): Promise<void>;
  /** Write this run's state reads to the list, without their answers. */
  remember(known: string): void;
  /** What the provider was asked and answered, for the error text of a silent chain. Names no address. */
  report(): string;
  close(): Promise<void>;
}

const OPEN_AT_ONCE = 4;
const TRY_MS = 20_000;
/** One read, all its tries included: well under the 90 s after which a silent chain ends the flow. */
const READ_MS = 45_000;

export async function upstreamProxy(target: string): Promise<UpstreamProxy> {
  const kept = new Map<string, Promise<unknown>>();
  const used = new Set<string>();
  const statuses: Record<string, number> = {};
  let open = 0, fromKept = 0, preloaded = 0, closed = false, pin: string | null = null;
  const waiting: (() => void)[] = [];

  const ask = async (body: Buffer | string | undefined, method = 'POST'): Promise<Answer> => {
    if (open >= OPEN_AT_ONCE) await new Promise<void>(r => waiting.push(r)); else open++;
    try {
      const end = Date.now() + READ_MS;
      for (let attempt = 1; ; attempt++) {
        let answer: Answer | null = null;
        try {
          const r = await fetch(target, { method, headers: { 'content-type': 'application/json' }, body: body as BodyInit | undefined, signal: AbortSignal.timeout(Math.max(1, Math.min(TRY_MS, end - Date.now()))) });
          answer = { status: r.status, type: r.headers.get('content-type') ?? 'application/json', body: Buffer.from(await r.arrayBuffer()) };
        } catch { /* no connection, or no answer in time */ }
        const status = answer ? String(answer.status) : 'none';
        statuses[status] = (statuses[status] ?? 0) + 1;
        if (answer && answer.status !== 429 && answer.status < 500) return answer;
        const pause = 500 * 2 ** (attempt - 1);
        if (closed || Date.now() + pause >= end) { if (answer) return answer; throw new Error('upstream unavailable'); }
        await new Promise(r => setTimeout(r, pause));
      }
    } finally {
      const next = waiting.shift();
      if (next) next(); else open--;
    }
  };

  /** The read without its block, or null when it isn't a state read at the fork's block. */
  const readOf = (c: Call): string | null => {
    if (pin === null || !STATE.has(c.method) || c.params?.at(-1) !== pin) return null;
    const [who, slot] = c.params as string[];
    // One spelling for each read, so the same one is found again.
    return JSON.stringify([c.method, who.toLowerCase(), ...(c.method === 'eth_getStorageAt' ? [`0x${BigInt(slot).toString(16)}`] : [])]);
  };
  /** One state read at the fork's block; asked once, kept only when it was answered. */
  const state = (read: string): Promise<unknown> => {
    const had = kept.get(read);
    if (had) return had;
    const [method, ...params] = JSON.parse(read);
    const p = ask(JSON.stringify({ jsonrpc: '2.0', id: 1, method, params: [...params, pin] })).then(a => {
      const j = a.status === 200 ? JSON.parse(a.body.toString('utf8')) : null;
      if (typeof j?.result !== 'string') throw a;
      return j.result as unknown;
    });
    kept.set(read, p);
    p.catch(() => kept.delete(read));
    return p;
  };

  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', c => chunks.push(c));
    req.on('end', async () => {
      const send = (a: Answer) => { res.writeHead(a.status, { 'content-type': a.type, 'content-length': a.body.length }); res.end(a.body); };
      try {
        const body = Buffer.concat(chunks);
        let call: Call | null = null;
        try { call = JSON.parse(body.toString('utf8')); } catch { /* not JSON-RPC */ }
        const read = call && !Array.isArray(call) ? readOf(call) : null;
        if (read === null) return send(await ask(req.method === 'GET' ? undefined : body, req.method === 'GET' ? 'GET' : 'POST'));
        used.add(read);
        if (kept.has(read)) fromKept++;
        try {
          send({ status: 200, type: 'application/json', body: Buffer.from(JSON.stringify({ jsonrpc: '2.0', id: call!.id ?? null, result: await state(read) })) });
        } catch (a) {
          // The provider's own refusal is passed on, with the asker's id.
          const refusal = a as Answer;
          if (!refusal?.body) throw a;
          let j: Record<string, unknown> | null = null;
          try { j = JSON.parse(refusal.body.toString('utf8')); } catch { /* not JSON: as it is */ }
          return send(j && !Array.isArray(j) ? { ...refusal, body: Buffer.from(JSON.stringify({ ...j, id: call!.id ?? null })) } : refusal);
        }
      } catch {
        res.writeHead(502, { 'content-type': 'text/plain' });
        res.end('upstream unavailable');
      }
    });
  });

  const load = (known: string): Record<string, number> => {
    try { return JSON.parse(readFileSync(known, 'utf8')); } catch { return {}; }
  };
  const { url, close } = await listen(server);
  return {
    url,
    async preload(block, known) {
      pin = `0x${block.toString(16)}`;
      const reads = Object.entries(load(known)).filter(([, runs]) => runs >= 2).map(([read]) => read);
      const results = await Promise.allSettled(reads.map(state));
      preloaded = results.filter(r => r.status === 'fulfilled').length;
      // Said now, before the flow starts: a provider that refuses these would refuse them in the middle of it.
      if (preloaded < reads.length) throw new Error(`${reads.length - preloaded} of ${reads.length} chain reads were not answered beforehand`);
    },
    remember(known) {
      // A read made by one run only is that run's own new wallets: it is dropped when the next run doesn't make it.
      const next: Record<string, number> = {};
      for (const [read, runs] of Object.entries(load(known))) if (runs >= 2 || used.has(read)) next[read] = runs;
      for (const read of used) next[read] = (next[read] ?? 0) + 1;
      mkdirSync(dirname(known), { recursive: true });
      writeFileSync(`${known}.${process.pid}`, JSON.stringify(next));
      renameSync(`${known}.${process.pid}`, known);
    },
    report: () => `provider answers by status ${JSON.stringify(statuses)}, ${open} open, ${waiting.length} waiting, ${preloaded} reads loaded beforehand, ${fromKept} answered from kept data`,
    async close() { closed = true; await close(); },
  };
}

/**
 * The test chain's door: one request at a time, in the order they came, so runs
 * are steady and repeatable. The fault relay sits in front of it, so Orbit's
 * faults are the same as before. What these flows therefore don't show is how
 * Orbit does when its requests reach a chain at the same time.
 */
export interface Door { url: string; report(): string; close(): Promise<void> }

export async function oneAtATime(target: string): Promise<Door> {
  const t = new URL(target);
  let last: Promise<void> = Promise.resolve();
  let queued = 0, longest = 0, answered = 0, slowest = { method: '-', ms: 0 }, now: { method: string; since: number } | null = null;
  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', c => chunks.push(c));
    req.on('end', () => {
      const body = Buffer.concat(chunks);
      queued++;
      longest = Math.max(longest, queued);
      last = last.then(() => new Promise<void>(done => {
        queued--;
        // Whoever asked has gone (its own timeout) before the chain was asked.
        if (res.destroyed) return done();
        let method = '?';
        try { const j = JSON.parse(body.toString('utf8')); method = Array.isArray(j) ? 'batch' : String(j.method); } catch { /* not JSON-RPC */ }
        now = { method, since: Date.now() };
        const end = () => { if (now) { const ms = Date.now() - now.since; if (ms > slowest.ms) slowest = { method: now.method, ms }; now = null; answered++; } done(); };
        const up = httpRequest({ hostname: t.hostname, port: t.port, path: '/', method: 'POST', headers: { 'content-type': 'application/json', 'content-length': body.length } }, r => {
          const got: Buffer[] = [];
          r.on('data', c => got.push(c));
          r.on('end', () => {
            const out = Buffer.concat(got);
            if (!res.destroyed) { res.writeHead(r.statusCode ?? 502, { 'content-type': r.headers['content-type'] ?? 'application/json', 'content-length': out.length }); res.end(out); }
            end();
          });
          r.on('error', () => { res.destroy(); end(); });
        });
        // Even when whoever asked has gone, the next request waits for the chain's answer to this one.
        up.on('error', () => { if (!res.headersSent && !res.destroyed) { res.writeHead(502); res.end(); } end(); });
        up.end(body);
      }));
    });
  });
  const { url, close } = await listen(server);
  return {
    url, close,
    report: () => `the chain answered ${answered} requests, ${queued} waiting (most at once ${longest}), slowest ${slowest.method} ${(slowest.ms / 1000).toFixed(1)} s${now ? `, on ${now.method} for ${Math.round((Date.now() - now.since) / 1000)} s` : ''}`,
  };
}
