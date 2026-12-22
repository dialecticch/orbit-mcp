import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseEther } from 'viem';
import { expect, type Page, type Response } from '@playwright/test';
import { note } from './fixtures.js';
import { balance } from './chain.js';
import type { Chain, World } from './world.js';

/**
 * “Turn on protection.”: Orbit turns protection on by itself after the setup. When a read fails just before the send,
 * the page shows what the protection wallet needs and asks the owner once more. A person reads the amounts and presses
 * “Approve and turn on protection”. Every press is noted with the amounts shown and Orbit's answer.
 */
const NAME = /^(Approve and turn on protection|Turn on protection)$/, ENABLE = '/api/console/enable_guardian_protection', MOST = 3;
const flat = (s: string) => s.replace(/\s+/g, ' ').trim();

export class Protect {
  readonly presses: string[] = [];
  /** The most the last accepted press allowed Orbit to send, as the page showed it. */
  atMost: bigint | null = null;
  private stopped = false;
  private failure: Error | null = null;
  private running: Promise<void> = Promise.resolve();
  /** Orbit refused the last press before anything went out: only then may the owner approve again. */
  private refused = true;
  /** The amount of the last press, as shown, and when “Check again” was pressed because the button stayed grey. */
  private amount: bigint | null = null;
  private checkedAt: string | null = null;

  constructor(private readonly page: Page, private readonly world: World, private readonly chain: Chain) {}

  private screen() { return this.page.locator('section[data-stop="watchdog-plan"]'); }
  private button() { return this.screen().getByRole('button', { name: NAME }); }

  /** The owner can approve right now, so nothing else on this screen is pressed. */
  async offered(): Promise<boolean> {
    return await this.button().isVisible().catch(() => false) && await this.button().isEnabled({ timeout: 500 }).catch(() => false);
  }
  async shown(): Promise<boolean> { return this.button().isVisible().catch(() => false); }

  /**
   * Looks for the button until `stop`: on a flaky connection it can be pressed only between two reads. When it stays grey
   * for a minute, “Check again” beside it is pressed, once.
   */
  watch() {
    this.running = (async () => {
      let grey: number | null = null;
      while (!this.stopped && !this.failure) {
        if (await this.offered()) {
          grey = null;
          await this.press().catch(e => { this.failure = e as Error; });
        } else if (!await this.shown()) grey = null;
        else {
          grey ??= Date.now();
          const again = this.screen().getByRole('button', { name: 'Check again', exact: true });
          if (!this.checkedAt && Date.now() - grey > 60_000 && await again.isEnabled({ timeout: 500 }).catch(() => false)
            && await again.click({ timeout: 1_000 }).then(() => true, () => false)) this.checkedAt = new Date().toISOString().slice(11, 19);
        }
        await new Promise(r => setTimeout(r, 100));
      }
    })();
  }
  async stop() { this.stopped = true; await this.running; this.fail(); }
  fail() { if (this.failure) throw this.failure; }

  private guardian(): string {
    const saved = JSON.parse(readFileSync(join(this.world.state, 'keystore', 'guardian.json'), 'utf8')).address as string;
    return (saved.startsWith('0x') ? saved : `0x${saved}`).toLowerCase();
  }

  private async press(): Promise<void> {
    if (!this.refused) throw new Error(`Orbit asks for the approval again though it didn't refuse the last one before sending: ${this.presses.join(' | ')}`);
    if (this.presses.length >= MOST) throw new Error(`“Approve and turn on protection” was pressed ${MOST} times and is offered again: ${this.presses.join(' | ')}`);
    const text = flat(await this.screen().innerText({ timeout: 500 }).catch(() => ''));
    const enough = text.includes('It already has enough.');
    const most = enough ? '0' : /At most (\d+(?:\.\d+)?) ETH with this approval\./.exec(text)?.[1], amount = enough ? '0' : /(\d+(?:\.\d+)?) ETH will be sent from your/.exec(text)?.[1];
    // The screen changed while it was read: nothing is pressed unseen.
    if (!most || !amount) return;
    // Paid already: an approval that would send again is never given.
    if (!enough && await balance(this.world, this.chain, this.guardian()) > 0n) return;
    const answer = this.page.waitForResponse((r: Response) => new URL(r.url()).pathname === ENABLE, { timeout: 180_000 }).catch(() => null);
    if (!await this.button().click({ timeout: 1_000 }).then(() => true, () => false)) return;
    const n = this.presses.push(`${new Date().toISOString().slice(11, 19)} ${amount} ETH, at most ${most} ETH: no answer`) - 1;
    if (!enough) { this.atMost = parseEther(most); this.amount = parseEther(amount); }
    this.refused = false;
    const r = await answer;
    if (!r) return;
    const body = (await r.text().catch(() => '')).replaceAll('\\', '');
    this.refused = !r.ok() || /"(lastEnable|status)":\s*"refused"/.test(body);
    this.presses[n] = this.presses[n].replace('no answer', `${r.status()}${this.refused ? ` refused: ${flat(body).slice(0, 200)}` : ''}`);
  }

  /** At the end: the protection wallet was paid exactly once, and never more than the page said. */
  async check(from: number): Promise<void> {
    const { world, chain } = this, guardian = this.guardian();
    const paid: bigint[] = [], end = Number(BigInt(await world.rpc(chain, 'eth_blockNumber')));
    for (let k = from + 1; k <= end; k++) {
      const block = await world.rpc(chain, 'eth_getBlockByNumber', [`0x${k.toString(16)}`, true]) as { transactions: { to: string | null; value: string; hash: string }[] };
      for (const t of block.transactions) {
        if (t.to?.toLowerCase() !== guardian || BigInt(t.value) === 0n) continue;
        if ((await world.rpc(chain, 'eth_getTransactionReceipt', [t.hash])).status === '0x1') paid.push(BigInt(t.value));
      }
    }
    const held = await balance(world, chain, guardian);
    note('protection', `${this.presses.length ? `pressed ${this.presses.length} time(s): ${this.presses.join(' | ')}` : 'came on by itself, nothing pressed'}; protection wallet paid ${paid.length} time(s): ${paid.join(', ') || 'never'} wei, holds ${held}${this.amount !== null && paid[0] > this.amount ? ` (more than the ${this.amount} shown first, within “At most”)` : ''}${this.checkedAt ? `; “Check again” pressed at ${this.checkedAt} after a minute without the button` : ''}`);
    expect(paid.length, 'the protection wallet was paid exactly once').toBe(1);
    expect(held, 'the protection wallet holds that one payment and nothing else').toBe(paid[0]);
    if (this.atMost !== null) expect(paid[0] <= this.atMost, `no more was sent than the page said (${paid[0]} of at most ${this.atMost})`).toBe(true);
  }
}
