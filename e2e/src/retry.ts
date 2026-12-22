import type { Locator, Page } from '@playwright/test';
import { note } from './fixtures.js';

/** The page's own retry buttons, which a person presses when offered. */
export const RETRY = /^(Check again|Check now|Try again|Retry)$/;
/** The setup approval from the wallet: its button asks the wallet, and says “Try again” once the approval couldn't be sent. */
const APPROVAL = '[data-approve="wallet"]';
/** How long presses may fail one after the other before the test says so and stops. */
const FAILING = 60_000;
const time = () => new Date().toISOString().slice(11, 19);
const flat = (s: string) => s.replace(/\s+/g, ' ').trim();

/**
 * Presses the retry a person would press when the page offers one, or two at once: an older message at the top can keep
 * its own “Try again” while the approval below asks for another try. The approval's button belongs to the step, so it goes
 * first; while the approval waits for the wallet nothing is pressed; another retry only when no approval is on screen.
 * Every press is noted with its time and button, and a press that failed with its reason.
 */
export class Retry {
  readonly presses: string[] = [];
  /** Presses on another retry while `counted` was on screen. */
  countedPresses = 0;
  private failingSince: number | null = null;
  private failure: Error | null = null;
  private pressing = false;
  private readonly twice = new Set<string>();

  constructor(private readonly page: Page, private readonly counted: string) {}

  approval() { return this.page.locator(APPROVAL); }

  /** One retry outside the approval, never more: a locator handler on two matching buttons stops every click on the page. */
  private elsewhere(name: string | RegExp = RETRY) {
    return this.page.locator(`body:not(:has(${APPROVAL}))`).getByRole('button', { name, exact: typeof name === 'string', disabled: false }).first();
  }

  /** While the test does something else: the page's retry is pressed first when it offers one, except when `unless` says no. */
  async whileActing(unless: () => Promise<boolean>) {
    await this.page.addLocatorHandler(this.elsewhere(), async () => {
      if (this.pressing || await unless()) return;
      await this.press(this.elsewhere());
    }, { noWaitAfter: true, times: 200 });
  }

  /** Presses what the page offers right now, once. `first` also takes the approval's button before it was ever pressed. */
  async pressOffered(first: boolean, others: string | RegExp = RETRY): Promise<void> {
    this.fail();
    await this.noteTwo().catch(() => {});
    try { await this.pressOne(first, others); } catch (e) { this.failed(`${time()} looking for the button`, e as Error); }
    this.fail();
  }

  private async pressOne(first: boolean, others: string | RegExp) {
    if (await this.approval().count() > 0) {
      const button = this.approval().getByRole('button', { name: first ? /^(Try again|Approve with your wallet)$/ : 'Try again', exact: true, disabled: false });
      if (await button.isVisible()) await this.press(button, 'the approval’s');
      else this.failingSince = null;
      return;
    }
    const other = this.elsewhere(others);
    if (await other.isVisible()) await this.press(other);
    else this.failingSince = null;
  }

  /** Stops the test once presses have failed for a minute, with exactly that reason. */
  fail() { if (this.failure) throw this.failure; }

  /** What was pressed, for the notes and for an error. */
  said() { return this.presses.join(' | ') || 'never'; }
  report() {
    note('retry', `pressed: ${this.said()}`);
    if (this.twice.size) note('retry', `more than one retry on screen at once: ${[...this.twice].join(' | ')}`);
  }

  private async press(button: Locator, whose = 'another message’s') {
    const at = time();
    this.pressing = true;
    try {
      // The words around the button say which message it belongs to.
      const label = flat(await button.innerText({ timeout: 1_000 }).catch(() => '?'));
      const near = flat(await button.evaluate(b => {
        let at = b.parentElement;
        while (at?.parentElement && at.innerText.trim() === (b as HTMLElement).innerText.trim()) at = at.parentElement;
        return at?.innerText ?? '';
      }, undefined, { timeout: 1_000 }).catch(() => ''));
      const which = `${at} ${whose} “${label}”${near && near !== label ? ` (${near.slice(0, 120)})` : ''}`;
      try {
        const counts = whose !== 'the approval’s' && await this.page.getByText(this.counted).first().isVisible();
        await button.click({ timeout: 5_000 });
        this.presses.push(which);
        this.failingSince = null;
        if (counts) this.countedPresses++;
      } catch (e) { this.failed(which, e as Error); }
    } finally { this.pressing = false; }
  }

  private failed(which: string, e: Error) {
    const why = flat(e.message).slice(0, 200);
    this.presses.push(`${which} FAILED: ${why}`);
    this.failingSince ??= Date.now();
    if (Date.now() - this.failingSince >= FAILING) this.failure = new Error(`presses have failed for a minute, last ${which}: ${why}`);
  }

  private async noteTwo() {
    const names = await this.page.getByRole('button', { name: RETRY }).filter({ visible: true }).allInnerTexts();
    if (names.length > 1) this.twice.add(names.map(flat).join(' + '));
  }
}
