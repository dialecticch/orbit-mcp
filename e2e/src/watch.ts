import type { Page } from '@playwright/test';

/**
 * The generic checks every flow carries, on every screen the owner sees:
 *
 * 1. no raw technical text is visible (JSON, HTTP bodies, error codes, stack
 *    or source text, internal identifiers);
 * 2. the page logs no console error and throws no uncaught exception;
 * 3. the setup phase (Start, Fund, Create, Approve, Protect) never goes back
 *    without a user action just before, and no screen loops.
 *
 * The page's own state is sampled from the DOM it renders:
 * `aside.wz-progress[data-phase-at]` is the phase, the first heading is the
 * screen. User actions are recorded by a capture listener the page can't see.
 */

/** Text an owner must never read. Each rule is named, so a finding says which. */
export const TECHNICAL: { name: string; re: RegExp }[] = [
  { name: 'JSON object', re: /\{\s*"[\w-]+"\s*:/ },
  { name: 'JSON-RPC or HTTP error code', re: /(?:^|[\s(])-32\d{3}\b|\b(?:HTTP|status|code)\s*[45]\d\d\b/i },
  { name: 'HTTP reason phrase', re: /\b(?:Too Many Requests|Bad Request|Unprocessable Entity|Internal Server Error|Bad Gateway|Service Unavailable|Gateway Timeout)\b/i },
  { name: 'rate-limit text', re: /\brate[- ]limit(?:ed)?\b|\b429\b/i },
  { name: 'stack or panic text', re: /\b(?:panicked at|stack backtrace|Traceback|Uncaught|TypeError|ReferenceError|SyntaxError)\b|\bat [A-Za-z_$][\w$.]*\s\(/ },
  { name: 'source path', re: /\b[\w./-]+\.(?:rs|tsx?|py)(?::\d+)?\b|(?:^|\s)\/(?:Users|home|private|tmp|var)\/\S+/ },
  { name: 'transport error', re: /\b(?:error sending request|connection (?:refused|reset|closed)|ECONNREFUSED|ECONNRESET|timed out after|reqwest|hyper::|tokio)\b/i },
  { name: 'raw JS value', re: /\[object Object\]|\bundefined\b|\bNaN\b/ },
  { name: 'internal identifier', re: /\b[a-z][a-z0-9]*(?:_[a-z0-9]+){1,}\b/ },
  { name: 'tool or route name', re: /\/api\/[\w/-]+|\bget_onboarding_status\b|\brun_quick_setup\b/ },
  { name: 'transaction hash', re: /\b0x[0-9a-fA-F]{64}\b/ },
];

export function technicalFindings(text: string): string[] {
  const out: string[] = [];
  for (const { name, re } of TECHNICAL) {
    const m = re.exec(text);
    if (m) {
      const at = m.index;
      out.push(`${name}: “…${text.slice(Math.max(0, at - 60), at + 80).replace(/\s+/g, ' ')}…”`);
    }
  }
  return out;
}

const PHASES = ['Start', 'Fund', 'Create', 'Approve', 'Protect', 'complete'];

export interface Sample { t: number; phase: string; screen: string; text: string; lastAction: number; acted?: boolean }

export class Watch {
  samples: Sample[] = [];
  consoleErrors: string[] = [];
  /** Orbit API answers of 400 and above (not failures by themselves: the page decides what to show). */
  apiErrors: string[] = [];
  technical: string[] = [];
  backwards: string[] = [];
  private timer: NodeJS.Timeout | null = null;
  /** The last phase seen (never the empty one shown between screens), and when the page last loaded. */
  private lastPhase = '';
  private lastScreen = '';
  private loadedAt = 0;
  private busy = false;

  constructor(private page: Page) {}

  async start(): Promise<void> {
    await this.page.addInitScript(() => {
      (window as any).__e2eLastAction = 0;
      const mark = () => { (window as any).__e2eLastAction = Date.now(); };
      for (const ev of ['click', 'keydown', 'submit', 'change']) window.addEventListener(ev, mark, true);
    });
    this.page.on('console', m => {
      if (m.type() !== 'error') return;
      const text = m.text();
      // A resource that failed to load is the browser's line, not the page's: the
      // API answer is recorded below. The favicon is not served by design.
      if (/^Failed to load resource/.test(text)) return;
      this.consoleErrors.push(text.slice(0, 500));
    });
    this.page.on('pageerror', e => this.consoleErrors.push(`uncaught: ${e.message.slice(0, 500)}`));
    this.page.on('response', async r => {
      if (r.status() < 400 || !r.url().includes('/api/')) return;
      const body = (await r.text().catch(() => '')).slice(0, 300);
      this.apiErrors.push(`${r.status()} ${new URL(r.url()).pathname}: ${body}`);
    });
    // A load or reload is the person's own act: the page may pass through earlier screens while it reads its state.
    this.page.on('framenavigated', f => { if (f === this.page.mainFrame()) this.loadedAt = Date.now(); });
    this.timer = setInterval(() => void this.sample(), 400);
  }

  async sample(): Promise<void> {
    if (this.busy || this.page.isClosed()) return;
    this.busy = true;
    try {
      const s = await this.page.evaluate(() => {
        const phase = document.querySelector('aside.wz-progress')?.getAttribute('data-phase-at') ?? '';
        const h = document.querySelector('main h1, main h2, h1, h2');
        return { phase, screen: (h?.textContent ?? '').trim().slice(0, 120), text: document.body.innerText, lastAction: (window as any).__e2eLastAction ?? 0 };
      });
      const prev = this.samples.at(-1);
      if (prev && prev.text === s.text && prev.phase === s.phase) return;
      const now = Date.now();
      // A change within 3 seconds of a user action (click, key, load) is that action's answer.
      this.samples.push({ t: now, ...s, acted: now - Math.max(s.lastAction, this.loadedAt) < 3_000 });
      for (const f of technicalFindings(s.text)) if (!this.technical.includes(f)) this.technical.push(f);
      const before = PHASES.indexOf(this.lastPhase);
      const after = PHASES.indexOf(s.phase);
      // Back a phase with no user action (click, key, load) in the last 5 seconds.
      const acted = Math.max(s.lastAction, this.loadedAt);
      if (before >= 0 && after >= 0 && after < before && now - acted > 5_000) {
        this.backwards.push(`${this.lastPhase} → ${s.phase} (screen “${this.lastScreen}” → “${s.screen}”) with no user action`);
      }
      if (after >= 0) { this.lastPhase = s.phase; this.lastScreen = s.screen; }
    } catch { /* navigating */ } finally { this.busy = false; }
  }

  /** A screen sequence that keeps coming back by itself: A, B, A, B, A, B with no user action between. */
  loops(): string[] {
    const seq: { key: string; acted: boolean }[] = [];
    for (const s of this.samples) {
      const key = `${s.phase}|${s.screen}`;
      if (!seq.length || seq.at(-1)!.key !== key) seq.push({ key, acted: !!s.acted });
    }
    const out: string[] = [];
    for (let i = 5; i < seq.length; i++) {
      const w = seq.slice(i - 5, i + 1);
      const alternates = w.every((x, j) => x.key === w[j % 2].key) && w[0].key !== w[1].key;
      if (alternates && w.slice(1).every(x => !x.acted)) out.push(`${w[0].key} ⇄ ${w[1].key}`);
    }
    return [...new Set(out)];
  }

  async stop(): Promise<void> {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
    await this.sample();
  }

  /** Every generic finding, one line each. */
  findings(): string[] {
    return [
      ...this.technical.map(t => `technical text on screen — ${t}`),
      ...this.consoleErrors.map(c => `console error — ${c}`),
      ...this.backwards.map(b => `step went back — ${b}`),
      ...this.loops().map(l => `screen loop — ${l}`),
    ];
  }

  screens(): string[] {
    return this.samples.map(s => `${s.phase || '-'} · ${s.screen}`).filter((v, i, a) => i === 0 || v !== a[i - 1]);
  }
}
