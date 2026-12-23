import type { Locator, Page } from '@playwright/test';
import type { Calm, Step } from './calm.js';
import { note } from './fixtures.js';

/** The page's own retry buttons, which a person presses when offered. */
export const RETRY = /^(Check again|Check now|Try again|Retry)$/;
/** The setup approval from the wallet: its button asks the wallet, and says “Try again” once the approval couldn't be sent. */
const APPROVAL = '[data-approve="wallet"]', PRESENT = '/api/console/present_batch_for_signing';
/** How long “Approve with your wallet” must stand there without a break, so the page's own start always comes first. */
const STANDS = 10_000;
/** Presses that fail one after the other for a minute stop the test: at least five, and never more than 20 s between two. */
const FAILING = 60_000, FAILURES = 5, APART = 20_000;
/** The same button is pressed again after ten seconds at the earliest: each press starts the page's own reading over. */
const BETWEEN = 10_000;
/** The page's message when Orbit couldn't check the setup before asking for its approval. */
export const UNCHECKED = 'Orbit couldn’t check your setup safely just now';
/** Every button but that message's “Check again”: it asks for a few minutes' wait, so only the step that waits presses it. */
const NOT_UNCHECKED = `xpath=//button[not(normalize-space()="Check again" and ancestor::*[*[@role="alert" and contains(., "${UNCHECKED}")]])]`;
/** The setup's own card, also after the approval went through. */
const CARD = /couldn’t check your setup safely|setup couldn’t be prepared|wasn’t prepared/;
const time = () => new Date().toISOString().slice(11, 19);
const flat = (s: string) => s.replace(/\s+/g, ' ').trim();

/**
 * Presses the retry a person would press when the page offers one, or two at once: an older message at the top can keep
 * its own “Try again” while the approval below asks for another try. The approval's button belongs to the step, so it goes
 * first; while the approval waits for the wallet nothing is pressed; another retry only when no approval is on screen.
 * An interrupted try can come back as “Approve with your wallet”: that is pressed only when the page had started the
 * approval by itself before (or the owner starts it), and only after it stood there for ten seconds.
 * Every press is noted with its time and button, and a press that failed with its reason.
 */
export class Retry {
  readonly presses: string[] = [];
  /** Presses on another retry while `counted` was on screen. */
  countedPresses = 0;
  /** When the presses failed that followed each other; a press that worked, or no button to press, ends the row. */
  private failures: number[] = [];
  private failure: Error | null = null;
  private pressing = false;
  /** The limits are signed, so the approval is due; and when the page then asked Orbit for it before anything was pressed there. */
  private due = false;
  private started: string | null = null;
  private approvalPressed = false;
  private readonly twice = new Set<string>();
  /** Counts the presses of each step; after three it switches the faults off for one more. */
  calm: Calm | null = null;
  /** When each button was last pressed, by its label. */
  private readonly last = new Map<string, number>();

  constructor(private readonly page: Page, private readonly counted: string) {
    page.on('request', r => {
      if (this.due && !this.started && !this.approvalPressed && new URL(r.url()).pathname === PRESENT) this.started = `by itself at ${time()}`;
    });
  }

  /** The limits were just signed. `bySelf`: the page has to start the setup approval, and the test never does it for the page. */
  limitsSigned(bySelf: boolean) { this.due = true; if (!bySelf) this.started = 'by the owner'; }

  approval() { return this.page.locator(APPROVAL); }

  /** One retry outside the approval, never more: a locator handler on two matching buttons stops every click on the page. */
  private elsewhere(name: string | RegExp = RETRY) {
    return this.page.locator(`body:not(:has(${APPROVAL}))`).getByRole('button', { name, exact: typeof name === 'string', disabled: false }).first();
  }

  /**
   * While the test does something else: the page's retry is pressed first when it offers one, except when `unless` says no,
   * and never the “Check again” of `UNCHECKED`.
   */
  async whileActing(unless: () => Promise<boolean>) {
    await this.page.addLocatorHandler(this.offered(), () => this.whileWaiting(unless), { noWaitAfter: true });
  }

  /** The same, once, where the test only looks: the handler above runs for its actions, not for its looks. */
  async whileWaiting(unless: () => Promise<boolean>) {
    if (this.pressing || !await this.offered().isVisible() || await unless()) return;
    await this.press(this.offered());
  }

  private offered() {
    return this.page.locator(`body:not(:has(${APPROVAL}))`).getByRole('button', { name: RETRY, disabled: false }).and(this.page.locator(NOT_UNCHECKED)).first();
  }

  /** Presses what the page offers right now, once. */
  async pressOffered(others: string | RegExp = RETRY): Promise<void> {
    this.fail();
    await this.noteTwo().catch(() => {});
    try { await this.pressOne(others); } catch (e) { this.failed(`${time()} looking for the button`, e as Error); }
    this.fail();
  }

  private async pressOne(others: string | RegExp) {
    if (await this.approval().count() > 0) {
      const offered = (name: string) => this.approval().getByRole('button', { name, exact: true, disabled: false });
      const again = offered('Try again'), plain = offered('Approve with your wallet');
      if (await again.isVisible()) await this.press(again, 'the approval’s');
      else if (this.started && await this.stands(plain)) await this.press(plain, 'the approval’s');
      else this.failures = [];
      return;
    }
    const other = this.elsewhere(others);
    if (await other.isVisible()) await this.press(other);
    else this.failures = [];
  }

  /** Stops the test once presses have failed for a minute, with exactly that reason. */
  fail() { this.calm?.fail(); if (this.failure) throw this.failure; }

  /** The setup step a press belongs to; null for everything else (status looks, protection). */
  private step(approval: boolean, label: string, near: string): Step | null {
    if (!this.due || !this.calm) return null;
    const before = this.calm.before();
    if (approval) return before;
    if (label !== 'Try again') return null;
    if (before && before !== 'send the signed approval') return before;
    return CARD.test(near) ? 'the setup card' : null;
  }

  /** What was pressed, for the notes and for an error. */
  said() { return this.presses.join(' | ') || 'never'; }
  report() {
    note('retry', `setup approval started ${this.started ?? 'neither by itself nor by the owner'}; pressed: ${this.said()}`);
    if (this.twice.size) note('retry', `more than one retry on screen at once: ${[...this.twice].join(' | ')}`);
  }

  private async stands(button: Locator): Promise<boolean> {
    for (const end = Date.now() + STANDS; Date.now() < end; await new Promise(r => setTimeout(r, 200))) if (!await button.isVisible()) return false;
    return button.isVisible();
  }

  private async press(button: Locator, whose = 'another message’s') {
    const at = time(), approval = whose === 'the approval’s';
    this.pressing = true;
    try {
      // The words around the button say which message it belongs to.
      const label = flat(await button.innerText({ timeout: 1_000 }).catch(() => '?'));
      if (Date.now() - (this.last.get(label) ?? 0) < BETWEEN) return;
      const near = flat(approval ? (await this.approval().getByRole('status').allInnerTexts().catch(() => [])).join(' ') || 'no sentence beside it' : await button.evaluate(b => {
        let at = b.parentElement;
        while (at?.parentElement && at.innerText.trim() === (b as HTMLElement).innerText.trim()) at = at.parentElement;
        return at?.innerText ?? '';
      }, undefined, { timeout: 1_000 }).catch(() => ''));
      const step = this.step(approval, label, near);
      if (this.calm && !await this.calm.allows(step)) return;
      if (approval) this.approvalPressed = true;
      const which = `${at} ${whose} “${label}”${near && near !== label ? ` (${near.slice(0, 160)})` : ''}`;
      try {
        const counts = !approval && await this.page.getByText(this.counted).first().isVisible();
        await button.click({ timeout: 5_000 });
        this.presses.push(which);
        this.last.set(label, Date.now());
        this.calm?.pressed(step);
        this.failures = [];
        if (counts) this.countedPresses++;
      } catch (e) { this.failed(which, e as Error); }
    } finally { this.pressing = false; }
  }

  private failed(which: string, e: Error) {
    const why = flat(e.message).slice(0, 200);
    this.presses.push(`${which} FAILED: ${why}`);
    const now = Date.now();
    if (now - (this.failures.at(-1) ?? now) > APART) this.failures = [];
    this.failures.push(now);
    if (this.failures.length >= FAILURES && now - this.failures[0] >= FAILING) this.failure = new Error(`presses have failed for a minute, last ${which}: ${why}`);
  }

  private async noteTwo() {
    const names = await this.page.getByRole('button', { name: RETRY }).filter({ visible: true }).allInnerTexts();
    if (names.length > 1) this.twice.add(names.map(flat).join(' + '));
  }
}
