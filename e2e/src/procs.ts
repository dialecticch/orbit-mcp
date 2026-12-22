import { spawn, type ChildProcess, type SpawnOptions } from 'node:child_process';
import { createWriteStream, type WriteStream } from 'node:fs';
import { createServer } from 'node:net';
import { Transform } from 'node:stream';

/**
 * Every process this harness starts, by exact pid. Teardown stops only these:
 * never a process found by name (another Orbit, anvil or curator on this
 * machine is not ours).
 */
export interface Proc {
  name: string;
  child: ChildProcess;
  pid: number;
  log: string;
}

/** Puts the time in front of each line that doesn't start with one, so every line of a log can be placed. */
export function stampLines(now: () => string = () => new Date().toISOString()): Transform {
  let rest = '';
  const stamped = (l: string) => (l.trim() && !/^(\x1b\[[0-9;]*m)*\d{4}-\d\d-\d\dT/.test(l) ? `${now()} ${l}` : l);
  return new Transform({
    decodeStrings: false,
    transform(chunk, _enc, cb) {
      const lines = (rest + String(chunk)).split('\n');
      rest = lines.pop()!;
      cb(null, lines.map(l => `${stamped(l)}\n`).join(''));
    },
    flush(cb) { cb(null, rest ? stamped(rest) : ''); },
  });
}

export function start(name: string, cmd: string, args: string[], opts: SpawnOptions & { log: string; stamp?: boolean }): Proc {
  const out: WriteStream = createWriteStream(opts.log, { flags: 'a' });
  const child = spawn(cmd, args, { ...opts, stdio: opts.stdio ?? ['ignore', 'pipe', 'pipe'] });
  if (!child.pid) throw new Error(`${name} did not start`);
  child.stdout?.pipe(out, { end: false });
  if (opts.stamp && child.stderr) {
    child.stderr.setEncoding('utf8');
    child.stderr.pipe(stampLines()).pipe(out, { end: false });
  } else child.stderr?.pipe(out, { end: false });
  return { name, child, pid: child.pid, log: opts.log };
}

/** Stop one process by its pid: TERM, then KILL after `graceMs`. */
export async function stop(p: Proc, graceMs = 5_000): Promise<void> {
  if (p.child.exitCode !== null || p.child.signalCode !== null) return;
  const exited = new Promise<void>(r => p.child.once('exit', () => r()));
  try { process.kill(p.pid, 'SIGTERM'); } catch { return; }
  const timer = new Promise<'late'>(r => setTimeout(() => r('late'), graceMs));
  if ((await Promise.race([exited, timer])) === 'late') {
    try { process.kill(p.pid, 'SIGKILL'); } catch { /* already gone */ }
    await exited;
  }
}

/** Ports the harness must never take: another session's owner page and its relay. */
const RESERVED = new Set([8437, 18461]);

/** A free loopback port (never a reserved one). */
export async function freePort(): Promise<number> {
  for (;;) {
    const port = await new Promise<number>((res, rej) => {
      const s = createServer();
      s.once('error', rej);
      s.listen(0, '127.0.0.1', () => {
        const a = s.address();
        const p = typeof a === 'object' && a ? a.port : 0;
        s.close(() => res(p));
      });
    });
    if (!RESERVED.has(port)) return port;
  }
}

/** Wait until `probe` resolves true, or fail with `what` after `timeoutMs`. */
export async function until(what: string, probe: () => Promise<boolean>, timeoutMs = 60_000, everyMs = 250): Promise<void> {
  const end = Date.now() + timeoutMs;
  for (;;) {
    try { if (await probe()) return; } catch { /* not yet */ }
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise(r => setTimeout(r, everyMs));
  }
}
