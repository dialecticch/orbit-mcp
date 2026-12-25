import type { Page, Request } from '@playwright/test';
import { note } from './fixtures.js';

/** The steps of the setup in which nothing is signed or paid, and the sending of the signed approval. */
export type Step = 'prepare the setup' | 'send up to the wallet' | 'send the signed approval' | 'Finish' | 'the setup card';
/** Presses while the connection is bad. The signed approval is asked four times at most, the last one on a good connection. */
const MOST: Record<Step, number> = { 'prepare the setup': 3, 'send up to the wallet': 3, 'send the signed approval': 2, 'Finish': 3, 'the setup card': 3 };
/** The page's requests that do one of these steps. */
const WORK = /^\/api\/(console\/(run_quick_setup|generate_onboarding_batch|present_batch_for_signing|submit_batch_signature|get_reviewed_batch_status)|onboarding\/finalize)$/;
const PRESENT = '/api/console/present_batch_for_signing', SUBMIT = '/api/console/submit_batch_signature', PLAN = '/api/console/get_protection_plan';
/** The page goes from one request to the next by itself: a button counts as offered again only this long after the last one. */
const SETTLED = 10_000;
/** The longest an open request may take to end, and a step to be through on a good connection. */
const ENDS = 300_000, THROUGH = 300_000;
const time = (at = Date.now()) => new Date(at).toISOString().slice(11, 23);

/**
 * On a bad connection three presses can all meet a fault, which says nothing about the button. So after three presses in
 * one step the faults are switched off, the requests that are still open end, and the button is pressed once more: that
 * press has to lead on. If it doesn't, a person would be stuck with a good connection too, and the test fails.
 * Once the step is through, the faults come back. When they were off, and for which step, is noted.
 */
export class Calm {
  private readonly count = new Map<Step, number>();
  private readonly open = new Set<Request>();
  private worked = 0;
  private presented = false;
  private submitted = false;
  private sent = false;
  private failure: Error | null = null;
  private off: { step: Step; at: number; ready: number; pressed: number } | null = null;
  private readonly times: string[] = [];

  /** `quiet` switches the faults off, `steady` on again. Counts from the moment the limits are signed. */
  constructor(page: Page, private readonly quiet: () => void, private readonly steady: () => void) {
    const path = (r: Request) => new URL(r.url()).pathname;
    page.on('request', r => {
      const p = path(r);
      if (!p.startsWith('/api/')) return;
      this.open.add(r);
      if (p === PRESENT) { this.presented = true; this.through('prepare the setup'); }
      if (p === SUBMIT) { this.submitted = true; this.through('prepare the setup', 'send up to the wallet'); }
      if (p === PLAN && this.sent) this.through('Finish', 'the setup card');
    });
    page.on('response', r => {
      // The page doesn't read every answer to its end, and then no end is reported. For the steps themselves the end counts.
      if (!WORK.test(path(r.request()))) this.open.delete(r.request());
      if (path(r.request()) === SUBMIT && r.ok()) { this.sent = true; this.through('send the signed approval'); }
    });
    const ended = (r: Request) => { if (this.open.delete(r) && WORK.test(path(r))) this.worked = Date.now(); };
    page.on('requestfinished', ended);
    page.on('requestfailed', ended);
  }

  /** Where the setup stands before the network has the approval; null afterwards. */
  before(): Step | null {
    if (this.sent) return null;
    return this.submitted ? 'send the signed approval' : this.presented ? 'send up to the wallet' : 'prepare the setup';
  }

  /** May the button that is offered be pressed now? No while the faults are being switched off, or while the page still works. */
  async allows(step: Step | null): Promise<boolean> {
    if (!step) return true;
    this.check();
    if (this.failure) return false;
    const off = this.off;
    if (off) {
      if (!off.ready) return false;
      if (!off.pressed) return true;
      if ([...this.open].some(r => WORK.test(new URL(r.url()).pathname)) || Date.now() - Math.max(this.worked, off.pressed) < SETTLED) return false;
      this.failure = new Error(`${off.step}: a press at ${time(off.pressed)} on a good connection did not lead on, a button is offered again (${step})`);
      this.say(this.failure.message);
      return false;
    }
    if ((this.count.get(step) ?? 0) < MOST[step]) return true;
    await this.switchOff(step);
    return false;
  }

  /** The button was pressed. */
  pressed(step: Step | null) {
    if (!step) return;
    this.count.set(step, (this.count.get(step) ?? 0) + 1);
    if (!this.off) return;
    this.off.pressed = Date.now();
    this.say(`${this.off.step}: pressed at ${time()} on a good connection`);
  }

  private async switchOff(step: Step) {
    const off = this.off = { step, at: Date.now(), ready: 0, pressed: 0 };
    this.quiet();
    const met = [...this.open];
    this.say(`${step}: faults OFF from ${time(off.at)}, after ${this.count.get(step)} presses; ${met.length} request(s) still open`);
    while (this.off === off && met.some(r => this.open.has(r))) {
      if (Date.now() - off.at > ENDS) { this.failure = new Error(`${step}: a request was still open ${ENDS / 1000} s after the faults were switched off`); return; }
      await new Promise(r => setTimeout(r, 200));
    }
    off.ready = Date.now();
    if (this.off === off) this.say(`${step}: open requests ended at ${time(off.ready)}`);
  }

  /** The setup is done, so whichever step was open is through. */
  end() { if (this.off) this.through(this.off.step); }

  private through(...steps: Step[]) {
    const off = this.off;
    if (!off || !steps.includes(off.step) || this.failure) return;
    this.off = null;
    this.steady();
    this.say(`${off.step}: through, faults ON again from ${time()}, off for ${Math.round((Date.now() - off.at) / 1000)} s; ${off.pressed ? 'one press on a good connection led on' : 'the page went on by itself, nothing pressed'}`);
  }

  private check() {
    const off = this.off;
    if (!this.failure && off?.ready && Date.now() - Math.max(off.ready, off.pressed) > THROUGH) {
      this.failure = new Error(`${off.step}: not through ${THROUGH / 1000} s after ${off.pressed ? 'the press' : 'the open requests ended'} on a good connection`);
      this.say(this.failure.message);
    }
  }

  /** Stops the test when a good connection didn't help. */
  fail() { this.check(); if (this.failure) throw this.failure; }

  private say(what: string) { this.times.push(what); console.log(`calm ${what}`); }

  report() {
    note('calm', `presses per step: ${[...this.count].map(([s, n]) => `${s} ${n}`).join(', ') || 'none'}; ${this.times.join(' | ') || 'the faults were never off'}`);
  }
}
