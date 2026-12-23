import type { Page, Response } from '@playwright/test';
import type { Calm } from './calm.js';
import { note } from './fixtures.js';

/** Buttons that start a setup run: pressed again only when Orbit's last run said that trying again helps. */
const RUN = /^(Start Orbit setup|Continue setup|Resume setup|Finish setup|Try the service again)$/;
/** Buttons that only read. */
const READ = /^(Check status|Check current state)$/;
/** Never pressed here, only noted: a new preparation or sending can lead to a second signature. */
const LEFT = /^(Prepare again|Check and finish sending)$/;
/** How long a button must stand there without a break, so the page's own start comes first; and presses per button at most. */
const STANDS = 10_000, MOST = 3;
const flat = (s: string) => s.replace(/\s+/g, ' ').trim();
const time = () => new Date().toISOString().slice(11, 19);

/**
 * A setup run that lost its connection can end with the page offering the same button again, with or without a word.
 * A person then presses it again. Every press is noted with the place and what the page said there.
 */
export class Again {
  readonly presses: string[] = [];
  private readonly count = new Map<string, number>();
  private readonly noted = new Set<string>();
  private label = '';
  private since = 0;
  private running = 0;
  /** What the last setup run answered. */
  private last: { retry: boolean; said: string } | null = null;

  /** From the limits signature on: a run button belongs to its setup step and is counted there. */
  calm: Calm | null = null;

  constructor(private readonly page: Page) {
    const run = (url: string) => new URL(url).pathname === '/api/console/run_quick_setup';
    page.on('request', r => { if (run(r.url())) { this.running++; this.last = null; } });
    page.on('requestfailed', r => { if (run(r.url())) { this.running--; this.last = { retry: false, said: 'no answer' }; } });
    page.on('response', async (r: Response) => {
      if (!run(r.url())) return;
      const body = await r.json().catch(() => null) as { retry?: boolean; stopped?: string; error?: string } | null;
      this.running--;
      this.last = { retry: body?.retry === true, said: `${r.status()} ${flat(body?.stopped ?? body?.error ?? 'no reason given').slice(0, 200)}` };
    });
  }

  /** One look. `strict`: a run button that stands there although Orbit didn't say that trying again helps ends the test. */
  async look(strict = false): Promise<void> {
    const offered = this.page.getByRole('button', { name: new RegExp(`${RUN.source}|${READ.source}|${LEFT.source}`), disabled: false }).first();
    const label = await offered.isVisible() ? flat(await offered.innerText({ timeout: 1_000 }).catch(() => '')) : '';
    if (!label || label !== this.label) { this.label = label; this.since = Date.now(); return; }
    if (this.running > 0) { this.since = Date.now(); return; }
    if (Date.now() - this.since < STANDS) return;
    const place = await offered.evaluate(b => {
      const at = b.closest('[data-stop], section, [role="group"], main') as HTMLElement | null;
      return `${at?.getAttribute('data-stop') ?? 'no name'}: ${at?.innerText ?? ''}`;
    }, undefined, { timeout: 1_000 }).then(t => flat(t).slice(0, 220), () => 'gone');
    const orbit = this.last ? `Orbit's last run: ${this.last.said}, ${this.last.retry ? 'try again' : 'not said to try again'}` : 'no setup run yet';
    if (LEFT.test(label)) return this.once(`“${label}” stands there and is not pressed (${place})`);
    if (RUN.test(label) && !this.last?.retry) {
      if (strict) throw new Error(`the page offers “${label}” again, but ${orbit}`);
      return this.once(`“${label}” stands there and is not pressed (${place}); ${orbit}`);
    }
    const n = this.count.get(label) ?? 0, step = RUN.test(label) ? this.calm?.before() ?? null : null;
    if (step) {
      const may = await this.calm!.allows(step);
      this.calm!.fail();
      if (!may) return;
    } else if (n >= MOST) throw new Error(`“${label}” was pressed ${MOST} times and is offered again (${place}); ${orbit}`);
    // The page can move on between the look and the press: then nothing was pressed.
    try { await offered.click({ timeout: 5_000 }); } catch (e) {
      if (await offered.isVisible()) throw e;
      this.label = '';
      return;
    }
    this.count.set(label, n + 1);
    this.calm?.pressed(step);
    this.label = '';
    const said = `${time()} “${label}”, press ${n + 1} (${place}); ${orbit}`;
    this.presses.push(said);
    console.log(`pressed again ${said}`);
  }

  private once(said: string) {
    if (this.noted.has(said)) return;
    this.noted.add(said);
    console.log(`left alone ${time()} ${said}`);
    note('again', `${time()} ${said}`);
  }

  report() { note('again', `${this.presses.length} more press(es): ${this.presses.join(' | ') || 'none'}`); }
}
