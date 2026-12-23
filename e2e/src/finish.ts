import { expect, type Page, type Response } from '@playwright/test';
import type { Calm } from './calm.js';
import { note } from './fixtures.js';
import type { Chain, World } from './world.js';

/**
 * The page's “Finish”: the setup went through on the network, and Orbit's own last step (activating it) was refused.
 * It is pressed on that one screen only, a few times at most, and every press is noted with Orbit's answer.
 */
const HEADING = 'Approved. Finishing up.', WORDS = 'That step did not complete. Nothing was sent twice.', MOST = 3;
const FINALIZE = '/api/onboarding/finalize', STATUS = '/api/console/get_reviewed_batch_status';
/** What Orbit answers when the network drops a read of that step. */
const REFUSED = { error: "Setup finalization: Orbit couldn't read the network's chain id from the network just now. Read this review again in a moment. (refused once by the test)" };
const time = () => new Date().toISOString().slice(11, 19);

export class Finish {
  readonly presses: string[] = [];
  /** Set when Orbit accepted the step after a press. */
  worked = false;
  private forced = false;
  private asked = 0;
  private readonly screen;

  /** `calm`: after three presses the faults are switched off, and one more has to lead on. */
  constructor(private readonly page: Page, private readonly calm: Calm | null = null) {
    this.screen = page.locator('section[data-stop="setup-review"]')
      .filter({ has: page.getByRole('heading', { name: HEADING, exact: true }) }).filter({ hasText: WORDS });
  }

  /** The page's own first try is refused once, unless a fault got there first: so every run comes past “Finish”. */
  async refuseFirst() {
    await this.page.route(url => url.pathname === FINALIZE, async route => {
      const first = ++this.asked === 1 && this.presses.length === 0;
      if (!first) return route.continue();
      this.forced = true;
      await route.fulfill({ status: 409, contentType: 'application/json', body: JSON.stringify(REFUSED) });
    });
  }

  button() { return this.screen.getByRole('button', { name: 'Finish', exact: true }); }

  /** Presses “Finish” if its screen shows. Fails when it is needed more than three times, or doesn't lead on once the connection is good. */
  async pressIfShown(): Promise<void> {
    const button = this.button();
    if (!await button.isVisible().catch(() => false) || !await button.isEnabled().catch(() => false)) return;
    if (this.calm) {
      const may = await this.calm.allows('Finish');
      this.calm.fail();
      if (!may) return;
    } else if (this.presses.length >= MOST) throw new Error(`“Finish” was pressed ${MOST} times and is offered again: ${this.presses.join(' | ')}`);
    const n = this.presses.push(`${time()} no answer`) - 1;
    // The page reads the setup's state first; when that is refused, the step itself is never asked for.
    const answer = this.page.waitForResponse((r: Response) => {
      const path = new URL(r.url()).pathname;
      return r.request().method() === 'POST' && (path === FINALIZE || (path === STATUS && !r.ok()));
    }, { timeout: 180_000 }).catch(() => null);
    // The screen moved on between the look and the click: nothing was pressed.
    if (!await button.click({ timeout: 5_000 }).then(() => true, () => false)) { this.presses.splice(n, 1); return; }
    this.calm?.pressed('Finish');
    const r = await answer;
    if (!r) return;
    const body = await r.json().catch(() => null) as { error?: string } | null;
    this.presses[n] = `${this.presses[n].slice(0, 8)} ${new URL(r.url()).pathname} ${r.status()}${body?.error ? ` ${body.error.slice(0, 160)}` : ''}`;
    if (r.ok()) this.worked = true;
  }

  /** At the end: “Finish” was needed, pressed, and accepted by Orbit. */
  check() {
    note('finish', `first try refused by ${this.forced ? 'the test, once' : 'the steady faults'}; “Finish” pressed ${this.presses.length} time(s): ${this.presses.join(' | ') || 'never'}`);
    expect(this.worked, 'Orbit finished the setup after “Finish” was pressed').toBe(true);
  }
}

/** `ProxyCreation`, which the Safe's factory logs for every wallet it creates. */
const CREATED = '0x4f51faf6c4561ff95f067657e43439f0f856d97c04d9ec9070a6199ad418e235';

/** Exactly one Safe was created since block `from`, and it is `safe`. */
export async function oneSafe(world: World, chain: Chain, from: number, safe: string): Promise<void> {
  const logs = await world.rpc(chain, 'eth_getLogs', [{ fromBlock: `0x${(from + 1).toString(16)}`, toBlock: 'latest', topics: [CREATED] }]) as { topics: string[]; data: string }[];
  // The new wallet is the event's first value: in the topics on newer factories, in the data on older ones.
  const made = logs.map(l => `0x${(l.topics[1] ?? l.data.slice(0, 66)).slice(-40)}`.toLowerCase());
  note('sent', `${made.length} Safe(s) created during the setup`);
  expect(made, 'exactly one Safe was created, the one Orbit recorded').toEqual([safe.toLowerCase()]);
}

/** Every transaction with an effect since block `from` is there once: same sender, target, value and data never twice. */
export async function nothingSentTwice(world: World, chain: Chain, from: number): Promise<void> {
  const seen = new Map<string, number>(), end = Number(BigInt(await world.rpc(chain, 'eth_blockNumber')));
  let sent = 0;
  for (let k = from + 1; k <= end; k++) {
    const block = await world.rpc(chain, 'eth_getBlockByNumber', [`0x${k.toString(16)}`, true]) as { transactions: { from: string; to: string | null; value: string; input: string; hash: string }[] };
    for (const t of block.transactions) {
      if ((await world.rpc(chain, 'eth_getTransactionReceipt', [t.hash])).status !== '0x1') continue;
      sent++;
      const key = [t.from, t.to, t.value, t.input].join(' ').toLowerCase();
      seen.set(key, (seen.get(key) ?? 0) + 1);
    }
  }
  const twice = [...seen.values()].filter(n => n > 1).length;
  note('sent', `${sent} transaction(s) went through during the setup, ${twice} of them more than once`);
  expect(sent, 'the setup sent something').toBeGreaterThan(0);
  expect(twice, 'nothing in the setup is sent twice').toBe(0);
}
