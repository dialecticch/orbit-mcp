import type { ChildProcess } from 'node:child_process';
import { createInterface } from 'node:readline';
import { scrub } from './scrub.js';

/**
 * The agent's side: a minimal MCP client over the orbit-mcp process's stdio,
 * as an agent app runs it (newline-delimited JSON-RPC). One tools/call answers
 * the tool's JSON payload, or throws its refusal text.
 */
export class Mcp {
  private next = 10;
  private waiting = new Map<number, (v: any) => void>();
  constructor(private child: ChildProcess) {
    const rl = createInterface({ input: child.stdout! });
    rl.on('line', line => {
      let v: any;
      try { v = JSON.parse(line); } catch { return; }
      const w = typeof v?.id === 'number' ? this.waiting.get(v.id) : undefined;
      if (w) { this.waiting.delete(v.id); w(v); }
    });
  }

  private send(frame: object) { this.child.stdin!.write(JSON.stringify(frame) + '\n'); }

  private rpc(method: string, params: object, timeoutMs: number): Promise<any> {
    const id = ++this.next;
    return new Promise((res, rej) => {
      const timer = setTimeout(() => { this.waiting.delete(id); rej(new Error(`${method}: no answer within ${timeoutMs / 1000} s`)); }, timeoutMs);
      this.waiting.set(id, v => { clearTimeout(timer); res(v); });
      this.send({ jsonrpc: '2.0', id, method, params });
    });
  }

  async initialize(): Promise<void> {
    const v = await this.rpc('initialize', { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'orbit-e2e-onboarding', version: '0' } }, 120_000);
    if (!v.result) throw new Error('orbit-mcp refused initialize');
    this.send({ jsonrpc: '2.0', method: 'notifications/initialized' });
  }

  async call(tool: string, args: Record<string, unknown> = {}, timeoutMs = 300_000): Promise<any> {
    const v = await this.rpc('tools/call', { name: tool, arguments: args }, timeoutMs);
    if (v.error) throw new Error(scrub(`${tool}: ${JSON.stringify(v.error)}`));
    const text: string = v.result?.content?.[0]?.text ?? '';
    let value: any = text;
    try { value = JSON.parse(text); } catch { /* plain text */ }
    if (v.result?.isError) throw Object.assign(new Error(scrub(`${tool}: ${text.slice(0, 2000)}`)), { payload: value });
    return value;
  }
}
