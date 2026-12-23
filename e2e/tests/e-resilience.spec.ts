import type { Page, Request, Response } from '@playwright/test';
import { test, expect, note } from '../src/fixtures.js';
import { OWNER, type World } from '../src/world.js';
import { eventually, isOwner, moduleEnabled, moduleOf, safeOf } from '../src/chain.js';
import { setupDoneByOrbit } from '../src/onboard.js';
import type { RpcCall } from '../src/faults.js';
import type { Owner } from '../src/owner.js';
import { Again } from '../src/again.js';
import { Calm } from '../src/calm.js';
import { Finish, nothingSentTwice, oneSafe } from '../src/finish.js';
import { Protect } from '../src/protect.js';
import { Retry, UNCHECKED } from '../src/retry.js';

test.use({ chains: ['base'] });

/** The share of Orbit's RPC requests refused, from the environment so a night can turn it up. */
const RATE_429 = Number(process.env.ORBIT_E2E_FAULT_429 ?? 0.1);
const RATE_DROP = Number(process.env.ORBIT_E2E_FAULT_DROP ?? 0.02);
/** How long one slow stretch may take before the flow calls it stuck, in minutes (0: each step's own limit). */
const PATIENCE = Number(process.env.ORBIT_E2E_PATIENCE_MIN ?? 0) * 60_000;
/** What the page says once preparation kept losing its connection. */
const NETWORK_WORDS = 'Orbit couldn’t reach the network just now. Nothing was sent.';
/** `allowedInstrRoot()`: the module's root, the read composition can't do without. */
const ROOT_READ = '0x27f99dfe';

/**
 * A fault that fails composition's first read and little else: the module's root read, and the code read of the
 * module that follows it (before the setup creates the module, a failed root read is checked against the module's
 * code, which says "no module yet, empty root"). Other code reads of the module go through.
 */
function compositionReads(world: World): (c: RpcCall) => boolean {
  const module = moduleOf(world, 'base')!.toLowerCase();
  let armedUntil = 0;
  return c => {
    const p = c.params as [{ to?: string; data?: string; input?: string }?, ...unknown[]];
    if (c.method === 'eth_call' && String(p[0]?.to ?? '').toLowerCase() === module && String(p[0]?.input ?? p[0]?.data ?? '').startsWith(ROOT_READ)) {
      armedUntil = Date.now() + 3_000;
      return true;
    }
    if (c.method === 'eth_getCode' && String(c.params[0] ?? '').toLowerCase() === module && Date.now() < armedUntil) {
      armedUntil = 0;
      return true;
    }
    return false;
  };
}

/**
 * The first setup run that starts from now on fails as a whole: Orbit can't read the network's id, whose requests are cut
 * from the moment the page asks for the run until Orbit has said so. Later runs get through. `match` is for the relay;
 * `failed` and `again` say when that run failed and when the page asked for the next one, `missing` how often Orbit then
 * answered that packages aren't installed yet.
 */
function failNextRun(page: Page) {
  let armed = false, asked: Request | null = null;
  const run = { failed: 0, answer: '', again: 0, missing: 0, match: (c: RpcCall) => armed && c.method === 'eth_chainId' };
  const is = (r: Request, tool: string) => r.method() === 'POST' && new URL(r.url()).pathname === `/api/console/${tool}`;
  page.on('request', r => {
    if (!is(r, 'run_quick_setup')) return;
    if (run.failed) { run.again ||= Date.now(); return; }
    if (!asked) { asked = r; armed = true; }
  });
  page.on('response', async r => {
    const req = r.request();
    if (req === asked) {
      armed = false;
      // The time first: the page may ask for the next run while the answer is still being read here.
      run.failed = Date.now();
      run.answer = `${r.status()} ${/"code":"([a-z_]+)"/.exec(await r.text().catch(() => ''))?.[1] ?? 'no code'}`;
    } else if (is(req, 'generate_onboarding_batch') && r.status() === 400 && (await r.text().catch(() => '')).includes('"packages_not_installed"')) run.missing++;
  });
  return run;
}

/** Every `composed` object in an answer, also inside a JSON text a tool answer carries. */
function composedIn(v: unknown, out: Record<string, unknown>[] = []): Record<string, unknown>[] {
  if (typeof v === 'string') {
    if (v.includes('"composed"')) { try { composedIn(JSON.parse(v), out); } catch { /* not JSON */ } }
  } else if (Array.isArray(v)) {
    for (const x of v) composedIn(x, out);
  } else if (v && typeof v === 'object') {
    for (const [k, x] of Object.entries(v)) {
      if (k === 'composed' && x && typeof x === 'object') out.push(x as Record<string, unknown>);
      composedIn(x, out);
    }
  }
  return out;
}

/** Orbit's words when a simulation did not start within its time. */
const NOT_STARTED = /waiting for node to spawn|did not start within/;

/** It asks to check again in a few minutes: a person waits a minute first, and gives up after five tries. */
const UNCHECKED_WAIT = 60_000, UNCHECKED_PRESSES = 5;

/**
 * Presses “Check again” inside that message only, never another one on the page; every press is noted with its time.
 * Says whether the message stands there: its “Check again” leads on, so a “Check status” above it is left alone meanwhile,
 * and for how long both stood there is noted. `look`: nothing is pressed.
 */
function checkAgain(page: Page, calm: Calm) {
  const button = page.getByRole('alert').filter({ hasText: UNCHECKED }).locator('xpath=..').getByRole('button', { name: 'Check again', exact: true });
  const status = page.getByRole('button', { name: 'Check status', exact: true }), clock = (at: number) => new Date(at).toISOString().slice(11, 19);
  let since = 0, presses = 0, both = 0;
  const beside = async (shown: boolean) => {
    if (shown && await status.first().isVisible()) { both ||= Date.now(); return; }
    if (!both) return;
    const said = `“Check status” and this “Check again” stood there together from ${clock(both)} to ${clock(Date.now())}; “Check status” not pressed, “Check again” pressed ${presses} time(s) so far`;
    both = 0;
    console.log(`check again ${said}`);
    note('check again', said);
  };
  return async (look = false): Promise<boolean> => {
    const shown = await button.isVisible();
    await beside(shown);
    if (!shown) { since = 0; return false; }
    since ||= Date.now();
    if (look) return true;
    if (Date.now() - since < UNCHECKED_WAIT || !await button.isEnabled({ timeout: 1_000 }).catch(() => false)) return true;
    const step = calm.before();
    if (!step && presses >= UNCHECKED_PRESSES) throw new Error(`Orbit still couldn’t check the setup after ${presses} presses of “Check again”`);
    const may = await calm.allows(step);
    calm.fail();
    if (!may) return true;
    try { await button.click({ timeout: 5_000 }); } catch (e) {
      // The message can go away by itself between the look and the press: the page went on, and nothing was pressed.
      if (await button.isVisible()) throw e;
      note('check again', `${new Date().toISOString().slice(11, 19)} not pressed: the message went away by itself`);
      since = 0;
      return false;
    }
    presses++;
    calm.pressed(step);
    const said = `${new Date().toISOString().slice(11, 19)} press ${presses}, ${Math.round((Date.now() - since) / 1000)} s after “${UNCHECKED}” appeared`;
    console.log(`check again ${said}`);
    note('check again', said);
    since = 0;
    return true;
  };
}

/** What Orbit answered the page: limits approvals, and setup runs whose composition lost its connection. */
function listen(page: Page) {
  const seen = { approvals: [] as { status: number; retryable: boolean; signature: string }[], composeRetry: 0, runs: 0 };
  page.on('response', async (r: Response) => {
    const path = new URL(r.url()).pathname;
    // For the log only: when each of these steps was answered, and whether its simulation was not started in time.
    const step = /^\/api\/console\/(generate_onboarding_batch|present_batch_for_signing|run_quick_setup)$/.exec(path)?.[1];
    if (step && r.request().method() === 'POST') {
      const at = new Date().toISOString(), late = NOT_STARTED.test(await r.text().catch(() => ''));
      console.log(`orbit ${at} ${step}: ${r.status()}${late ? ', the simulation did not start in time' : ''}`);
    }
    if (/^\/api\/proposals\/[^/]+\/approve$/.test(path) && r.request().method() === 'POST') {
      const body = await r.json().catch(() => ({}));
      const signature = String(JSON.parse(r.request().postData() ?? '{}').signature ?? '');
      seen.approvals.push({ status: r.status(), retryable: body?.retryable === true, signature });
    }
    if (path === '/api/console/run_quick_setup' && r.request().method() === 'POST') {
      seen.runs++;
      const body = await r.json().catch(() => null);
      if (composedIn(body).some(c => c.ok === false && c.retry === true && c.code === undefined)) seen.composeRetry++;
    }
  });
  return seen;
}

// The limits are signed as a readable text; the setup's own signature is a 32-byte code, which is not counted here.
const isCode = (data: unknown) => /^0x[0-9a-fA-F]{64}$/.test(String(data));
const codeSignatures = (owner: Owner) => owner.wallet.calls.filter(c => c.method === 'personal_sign' && isCode(c.params[0])).length;
const limitSignatures = (owner: Owner) => owner.wallet.calls.filter(c => c.method === 'personal_sign' && !isCode(c.params[0])).length;

/**
 * The setup approval from the wallet, as a person does it on a flaky day: Approve, and when the page says the
 * approval couldn't be sent, its own Try again, until the wallet is asked. (A locator handler doesn't fire while
 * a poll waits, so the presses are made here.)
 */
async function approveThroughFaults(owner: Owner, page: Page, retry: Retry, again: Again, calm: Calm) {
  // After limits signed from “Approve with your wallet”, the setup approval (step 2 of 2) starts by itself once Orbit
  // has prepared it: nothing is pressed for it, only the page's “Try again” when offered, or the
  // approval's own button once the page had started it and it stands there again. Otherwise the owner presses.
  // When Orbit couldn't check the setup, a person presses that message's “Check again”; the approval still starts by itself.
  const bySelf = owner.setupStartsBySelf();
  const asked = () => owner.wallet.calls.filter(c => /^(personal_sign|eth_signTypedData_v4|eth_sendTransaction)$/.test(c.method)).length;
  const before = asked();
  const done = () => bySelf ? owner.signedAfterLimits() : asked() > before;
  const end = Date.now() + (PATIENCE || 600_000), unchecked = checkAgain(page, calm);
  while (!done()) {
    if (Date.now() > end) throw new Error(`${bySelf ? 'the wallet was never asked to approve the setup by itself' : 'the wallet was never asked to approve the setup'}; pressed: ${retry.said()}`);
    await retry.pressOffered('Try again');
    if (!await unchecked()) await again.look();
    await page.waitForTimeout(3_000);
  }
  await unchecked(true);
}

/** Wait for Orbit's own word, pressing the page's offered retry as a person would while they wait. */
async function waitPressingRetries<T>(retry: Retry, what: string, f: () => T | null | Promise<T | null>, timeoutMs: number,
  asking: () => Promise<boolean> = async () => false): Promise<T> {
  let last = 0;
  return eventually(what, async () => {
    const v = await f();
    if (v !== null && v !== undefined) return v;
    // While the page asks the owner to approve something, a person answers that and doesn't press a retry beside it.
    if (Date.now() - last > 5_000 && !await asking()) {
      last = Date.now();
      await retry.pressOffered();
    }
    return null;
  }, timeoutMs);
}

/** The first setup up to the limits screen, the same steps a person takes. */
async function upToLimits(owner: Owner, world: World, retry: Retry, again: Again) {
  await owner.open();
  await owner.accessCode();
  await owner.connectWallet();
  await owner.continueWithWallet();
  await owner.createAgentWalletAndBackup();
  await owner.fundAgent();
  const safe = await waitPressingRetries(retry, 'Orbit to record the new Safe', async () => {
    const made = safeOf(world, 'base');
    if (!made) await again.look(true);
    return made;
  }, 600_000);
  expect(await isOwner(world, 'base', safe, OWNER)).toBe(true);
  await owner.choosePackages();
  await owner.limits('1000', 'Cautious');
  return safe;
}

/**
 * (e) The same first setup with Orbit's connection to Base (and its reference
 * reads) answering 429 or dropping requests at a fixed rate (seeded:
 * ORBIT_E2E_FAULT_SEED). The owner does exactly what they do on a good day,
 * plus the page's own "Check again" / "Check now" / "Try again" when offered.
 *
 * On top of the steady faults, three forced ones prove the page gets past them
 * by itself: Orbit's check of the limits signature loses its owner read (the
 * page sends the same signature again; the wallet signs once), the run that
 * installs the packages after the limits fails as a whole (the page starts it
 * again; nobody presses anything), and composing the setup then loses its
 * connection (the page prepares again; nobody presses Prepare or the
 * preparation's Try again).
 *
 * The page's own finish after the setup went through is refused once too: “Finish” is on screen, a person presses it, and
 * setup then ends with protection on and nothing sent twice. When the faults stop Orbit from turning protection on by
 * itself, the page asks once more, and a person approves it there.
 */
test('first setup completes through a rate-limited, flaky connection', async ({ owner, world, page }) => {
  test.setTimeout(45 * 60_000 + 2 * PATIENCE);
  const relay = world.forks.base!.relay;
  const steady = () => relay.set({ rate429: RATE_429, rateDrop: RATE_DROP, only: undefined, match: undefined });
  steady();
  const seen = listen(page);
  const start = Number(BigInt(await world.rpc('base', 'eth_blockNumber')));
  // After three presses in one step of the setup the faults are off for one more, which has to lead on.
  const calm = new Calm(page, () => relay.set({ rate429: 0, rateDrop: 0, only: undefined, match: undefined }), steady);
  const finish = new Finish(page, calm);
  await finish.refuseFirst();
  // A person presses the page's own retry when it offers one; nothing else. A press on the preparation's own
  // Try again is counted: preparation must get past its connection fault by itself.
  const retry = new Retry(page, NETWORK_WORDS);
  const protect = new Protect(page, world, 'base');
  // The owner is asked to approve protection: that is pressed (or about to be), not “Check again” beside it.
  await retry.whileActing(() => protect.shown());

  // The same for a step's own button when a cut connection brings it back.
  const again = new Again(page);
  owner.patient = true;
  owner.meanwhile = () => retry.whileWaiting(() => protect.shown());
  const safe = await upToLimits(owner, world, retry, again);

  // (a) The limits are signed once. Orbit's first check of the signature can't read the owners (every
  // eth_blockNumber dropped, its own second read too), says retryable, and the page sends the same signature again.
  await expect(owner.signButton()).toBeVisible({ timeout: 300_000 });
  relay.set({ rate429: 0, rateDrop: 1, only: ['eth_blockNumber'], match: undefined });
  const first = page.waitForResponse(r => /\/approve$/.test(r.url()) && r.request().method() === 'POST', { timeout: 120_000 });
  await owner.signSetupApproval();
  retry.limitsSigned(owner.setupStartsBySelf());
  retry.calm = calm;
  again.calm = calm;
  await first;
  // (b) The next setup run fails as a whole, once. (c) In the runs after it, composition loses its connection until Orbit
  // has told the page so once.
  const install = failNextRun(page), composition = compositionReads(world);
  relay.set({ rate429: 0, rateDrop: 1, only: undefined, match: c => install.match(c) || (install.failed > 0 && composition(c)) });
  await expect.poll(() => seen.approvals.length, { message: 'the first limits answer was read' }).toBeGreaterThan(0);
  expect(seen.approvals[0], 'the first limits check could not read the owners').toMatchObject({ status: 422, retryable: true });
  await expect.poll(() => seen.approvals.some(a => a.status === 200), { message: 'the page sent the limits signature again and it was accepted', timeout: 120_000 }).toBe(true);
  expect(new Set(seen.approvals.map(a => a.signature)).size, 'every approval carried the same signature').toBe(1);
  expect(limitSignatures(owner), 'the wallet signed the limits once').toBe(1);

  await expect.poll(() => install.failed, { message: 'the setup run after the limits was answered', timeout: 300_000 }).toBeGreaterThan(0);
  await expect.poll(() => install.answer, { message: 'that run failed because Orbit could not reach the network' }).toBe('400 rpc_unreachable');
  const composedBefore = seen.composeRetry, pressedBefore = retry.presses.length;
  await expect.poll(() => install.again, { message: 'the page started the install again by itself after it failed', timeout: 300_000 }).toBeGreaterThan(0);
  expect(retry.presses.length, 'nothing was pressed between the failed install and the next one').toBe(pressedBefore);
  note('install', `failed once; started again by itself after ${Math.round((install.again - install.failed) / 1000)} s; packages missing in ${install.missing} answers`);

  await expect.poll(() => seen.composeRetry, { message: 'a setup run whose composition lost its connection', timeout: 900_000 }).toBeGreaterThan(composedBefore);
  steady();
  note('forced', `limits approvals ${seen.approvals.map(a => a.status).join(',')}; setup runs ${seen.runs}, composition lost its connection in ${seen.composeRetry}`);

  await approveThroughFaults(owner, page, retry, again, calm).catch(e => { calm.report(); throw e; }).finally(() => { retry.report(); again.report(); });
  expect(limitSignatures(owner), 'the limits were never asked again').toBe(1);
  protect.watch();
  await waitPressingRetries(retry, 'Orbit to finish setup with protection on', async () => {
    protect.fail();
    await finish.pressIfShown();
    if (!await protect.shown()) await again.look();
    calm.fail();
    return (await setupDoneByOrbit(world, 'base').catch(() => false)) || null;
  }, PATIENCE || 900_000, () => protect.shown()).finally(() => {
    calm.report();
    retry.report();
    again.report();
    if (owner.pressedAgain.length) note('again', owner.pressedAgain.join(' | '));
    if (!finish.worked) note('finish', `pressed: ${finish.presses.join(' | ') || 'never'}`);
    if (protect.presses.length) note('protection', `pressed: ${protect.presses.join(' | ')}`);
  });
  calm.end();
  await protect.stop();
  finish.check();
  note('finish', `${new Date().toISOString().slice(11, 19)} setup done with protection on`);
  expect(await moduleEnabled(world, 'base', safe)).toBe(true);
  await nothingSentTwice(world, 'base', start);
  await oneSafe(world, 'base', start, safe);
  expect(owner.wallet.sent.length, 'the owner paid for the setup once').toBe(1);
  expect(codeSignatures(owner), 'the wallet signed the setup approval four times at most').toBeLessThanOrEqual(4);
  await protect.check(start);

  note('faults', `${relay.injected.length} of ${relay.methods.length} requests refused or dropped`);
  expect(relay.injected.length, 'the relay did inject faults').toBeGreaterThan(0);
  const ready = await owner.readyOnceOrbitIsDone();
  expect(ready.byItself, `the page says “Your Orbit is ready.” by itself once Orbit is done. Shown: ${ready.shown}`).toBe(true);
  expect(retry.countedPresses, 'nobody pressed Try again on preparation').toBe(0);
  expect(owner.faults).toEqual([]);
});

/**
 * (e, persistent) Composition keeps losing its connection. The page prepares again by itself a few times, then
 * says so plainly with Try again; once the connection is back, Try again prepares the setup.
 */
test('preparation that keeps losing its connection says so, and Try again works once it is back', async ({ owner, world, page }) => {
  test.setTimeout(30 * 60_000);
  const relay = world.forks.base!.relay;
  const seen = listen(page);
  await upToLimits(owner, world, new Retry(page, NETWORK_WORDS), new Again(page));
  relay.set({ rate429: 0, rateDrop: 1, match: compositionReads(world) });
  await owner.signSetupApproval();
  const words = page.getByText(NETWORK_WORDS);
  await expect(words).toBeVisible({ timeout: 900_000 });
  // The words' own button: another message on the page can carry a “Try again” too.
  const again = page.locator('.setup-preparation-inline').filter({ has: words }).getByRole('button', { name: 'Try again', exact: true });
  await expect(again).toBeEnabled();
  expect(seen.composeRetry, 'the page prepared again by itself before saying so').toBeGreaterThan(1);
  // Nothing more runs by itself once the page has said so.
  const runs = seen.runs;
  await page.waitForTimeout(30_000);
  expect(seen.runs, 'no run by itself after the page said so').toBe(runs);
  note('forced', `setup runs before the words ${runs}; composition lost its connection in ${seen.composeRetry}`);

  relay.clear();
  await again.click();
  // The limits were signed from “Approve with your wallet”: once the setup is prepared, the wallet is asked for it by itself.
  if (owner.setupStartsBySelf()) await expect.poll(() => owner.signedAfterLimits(), { message: 'the wallet was asked for the setup by itself', timeout: 600_000 }).toBe(true);
  else await expect(owner.button('Approve with your wallet')).toBeVisible({ timeout: 600_000 });
  await expect(words).toBeHidden();
  expect(limitSignatures(owner), 'the wallet signed the limits once').toBe(1);
});
