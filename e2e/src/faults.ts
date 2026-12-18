import { createServer, request as httpRequest, type Server } from 'node:http';
import type { Socket } from 'node:net';

/**
 * A loopback JSON-RPC relay in front of one fork. Orbit's config names the
 * relay, never the fork, so every read and send Orbit makes on that network
 * crosses it. Faults are injectable at run time:
 *
 * - `rate429`: share of requests answered `429 Too Many Requests` with a
 *   provider-shaped body (the shape public endpoints send);
 * - `rateDrop`: share of requests whose connection is cut with no answer;
 * - `only`: when set, faults hit only these methods (e.g. `eth_call`);
 * - `match`: when set, faults hit only requests with a call it accepts (a
 *   method and its params, e.g. one contract read), so a test can fail one
 *   step of Orbit's work and leave the rest of the connection alone;
 * - `feeFactor`: when above 1, the network's fee answers (`eth_gasPrice`,
 *   `eth_maxPriorityFeePerGas`, `eth_feeHistory` base fees) are multiplied by
 *   it, as when fees rise between two steps. Nothing else changes: blocks,
 *   balances and sends still come from the fork. Fee calls inside a mixed
 *   JSON-RPC batch are raised too; the batch's other answers are left alone;
 * - `feeAfterSend`: with `feeFactor`, holds the raise back until Orbit's next
 *   `eth_sendRawTransaction` has passed, so one send (the setup batch) is
 *   priced at the fork's fees and every step after it sees the raised ones.
 *
 * The draw is a seeded PRNG, so a run with the same seed and the same request
 * order injects the same faults. `methods` and `injected` record what Orbit
 * asked and what was refused, for the test to assert on.
 */
export interface RpcCall { method: string; params: unknown[] }
export interface FaultSettings { rate429: number; rateDrop: number; only?: string[]; match?: (call: RpcCall) => boolean; feeFactor?: number; feeAfterSend?: boolean }

const FEE_METHODS = ['eth_gasPrice', 'eth_maxPriorityFeePerGas', 'eth_feeHistory'];

const times = (hex: unknown, k: bigint) => typeof hex === 'string' && /^0x[0-9a-f]+$/i.test(hex) ? `0x${(BigInt(hex) * k).toString(16)}` : hex;

/** One answer with its fee figures multiplied by `k` (the shape each fee method returns). */
function raiseFees(answer: { result?: unknown } | null, method: string, k: bigint) {
  if (!answer || answer.result == null || !FEE_METHODS.includes(method)) return answer;
  if (method === 'eth_feeHistory') {
    const h = answer.result as { baseFeePerGas?: unknown[] };
    if (Array.isArray(h.baseFeePerGas)) h.baseFeePerGas = h.baseFeePerGas.map(b => times(b, k));
  } else answer.result = times(answer.result, k);
  return answer;
}

export interface RpcRelay {
  url: string;
  faults: FaultSettings;
  readonly methods: string[];
  readonly injected: { method: string; kind: '429' | 'drop' }[];
  set(f: Partial<FaultSettings>): void;
  clear(): void;
  close(): Promise<void>;
}

function prng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

export async function rpcRelay(target: string, seed = Number(process.env.ORBIT_E2E_FAULT_SEED ?? 1)): Promise<RpcRelay> {
  const t = new URL(target);
  const rand = prng(seed);
  const methods: string[] = [];
  const injected: RpcRelay['injected'] = [];
  const faults: FaultSettings = { rate429: 0, rateDrop: 0 };
  let sent = false; // a send passed since `feeAfterSend` was armed
  const sockets = new Set<Socket>();
  const server: Server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', c => chunks.push(c));
    req.on('end', () => {
      const body = Buffer.concat(chunks);
      let calls: RpcCall[] = [];
      try {
        const j = JSON.parse(body.toString('utf8'));
        calls = (Array.isArray(j) ? j : [j]).map((x: { method?: unknown; params?: unknown }) => ({ method: String(x?.method), params: Array.isArray(x?.params) ? x.params : [] }));
      } catch { /* not JSON-RPC */ }
      const names = calls.map(c => c.method);
      methods.push(...names);
      const hit = (!faults.only || names.some(n => faults.only!.includes(n))) && (!faults.match || calls.some(c => faults.match!(c)));
      if (hit && faults.rateDrop > 0 && rand() < faults.rateDrop) {
        injected.push({ method: names.join(','), kind: 'drop' });
        req.socket.destroy();
        return;
      }
      if (hit && faults.rate429 > 0 && rand() < faults.rate429) {
        injected.push({ method: names.join(','), kind: '429' });
        const msg = JSON.stringify({ jsonrpc: '2.0', id: null, error: { code: -32005, message: 'Too Many Requests: rate limit exceeded' } });
        res.writeHead(429, { 'content-type': 'application/json', 'retry-after': '1' });
        res.end(msg);
        return;
      }
      const armed = !faults.feeAfterSend || sent;
      if (faults.feeAfterSend && names.includes('eth_sendRawTransaction')) sent = true;
      const factor = armed && faults.feeFactor && faults.feeFactor > 1 && calls.some(c => FEE_METHODS.includes(c.method)) ? BigInt(Math.round(faults.feeFactor)) : 0n;
      const up = httpRequest(
        { hostname: t.hostname, port: t.port, path: t.pathname + t.search, method: 'POST', headers: { 'content-type': 'application/json', 'content-length': body.length } },
        r => {
          if (!factor) { res.writeHead(r.statusCode ?? 502, r.headers); r.pipe(res); return; }
          const parts: Buffer[] = [];
          r.on('data', c => parts.push(c));
          r.on('end', () => {
            let out = Buffer.concat(parts);
            try {
              const j = JSON.parse(out.toString('utf8'));
              const raised = Array.isArray(j) ? j.map((a, i) => raiseFees(a, calls[i]?.method ?? '', factor)) : raiseFees(j, calls[0].method, factor);
              out = Buffer.from(JSON.stringify(raised));
            } catch { /* not JSON: passed on as it came */ }
            const { 'content-length': _len, 'transfer-encoding': _te, ...headers } = r.headers;
            res.writeHead(r.statusCode ?? 502, { ...headers, 'content-length': out.length });
            res.end(out);
          });
        },
      );
      up.on('error', () => { try { res.writeHead(502); res.end(); } catch { req.socket.destroy(); } });
      up.end(body);
    });
  });
  server.on('connection', s => { sockets.add(s); s.on('close', () => sockets.delete(s)); });
  await new Promise<void>(r => server.listen(0, '127.0.0.1', () => r()));
  const addr = server.address();
  const port = typeof addr === 'object' && addr ? addr.port : 0;
  return {
    url: `http://127.0.0.1:${port}`,
    faults,
    methods,
    injected,
    set(f) { if (f.feeAfterSend) sent = false; Object.assign(faults, f); },
    clear() { faults.rate429 = 0; faults.rateDrop = 0; delete faults.only; delete faults.match; delete faults.feeFactor; delete faults.feeAfterSend; sent = false; },
    close: () => new Promise<void>(r => { for (const s of sockets) s.destroy(); server.close(() => r()); }),
  };
}

/**
 * The fork's own upstream, behind a loopback proxy: anvil is given only
 * `http://127.0.0.1:<port>`, so the upstream URL (which may carry a provider
 * key) never appears on anvil's command line, in its log, in its errors or in
 * anything Orbit or the page shows. The URL lives only in this test process.
 * A failed upstream call answers 502 with a plain body that names nothing.
 */
export interface UpstreamProxy { url: string; close(): Promise<void> }

export async function upstreamProxy(target: string): Promise<UpstreamProxy> {
  const sockets = new Set<Socket>();
  const server: Server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', c => chunks.push(c));
    req.on('end', async () => {
      try {
        // A connection that couldn't be made (a burst of new connections on a slow network) is tried again
        // twice; an answer, whatever its status, is passed on as it is.
        const ask = () => fetch(target, {
          method: req.method === 'GET' ? 'GET' : 'POST',
          headers: { 'content-type': 'application/json' },
          body: req.method === 'GET' ? undefined : Buffer.concat(chunks),
          signal: AbortSignal.timeout(120_000),
        });
        let r: globalThis.Response | undefined;
        for (let attempt = 1; !r; attempt++) {
          try { r = await ask(); } catch (e) {
            if (attempt >= 3) throw e;
            await new Promise(res => setTimeout(res, 500 * attempt));
          }
        }
        const body = Buffer.from(await r.arrayBuffer());
        res.writeHead(r.status, { 'content-type': r.headers.get('content-type') ?? 'application/json', 'content-length': body.length });
        res.end(body);
      } catch {
        res.writeHead(502, { 'content-type': 'text/plain' });
        res.end('upstream unavailable');
      }
    });
  });
  server.on('connection', s => { sockets.add(s); s.on('close', () => sockets.delete(s)); });
  await new Promise<void>(r => server.listen(0, '127.0.0.1', () => r()));
  const addr = server.address();
  const port = typeof addr === 'object' && addr ? addr.port : 0;
  return {
    url: `http://127.0.0.1:${port}`,
    close: () => new Promise<void>(r => { for (const s of sockets) s.destroy(); server.close(() => r()); }),
  };
}
