import { test, expect, knownFaults, note } from '../src/fixtures.js';
import { OWNER } from '../src/world.js';
import { eventually, isOwner, moduleEnabled, safeOf } from '../src/chain.js';
import { setupDoneByOrbit } from '../src/onboard.js';

test.use({ chains: ['base'] });

/** The share of Orbit's RPC requests refused, from the environment so a night can turn it up. */
const RATE_429 = Number(process.env.ORBIT_E2E_FAULT_429 ?? 0.1);
const RATE_DROP = Number(process.env.ORBIT_E2E_FAULT_DROP ?? 0.02);

/**
 * (e) The same first setup with Orbit's connection to Base (and its reference
 * reads) answering 429 or dropping requests at a fixed rate (seeded:
 * ORBIT_E2E_FAULT_SEED). The owner does exactly what they do on a good day,
 * plus the page's own "Check again" / "Check now" / "Try again" when offered.
 * The page itself tries a check that a passing fault left open again a few
 * times, and a stage the connection made Orbit skip never leaves the page
 * without a way forward. The page must never loop or jump back a step, every
 * error is a plain sentence (the generic checks), and setup completes.
 *
 * A step that does not get past the faults within its patience ends the flow
 * as `fixme`, naming the step and what the page shows there.
 */
test('first setup completes through a rate-limited, flaky connection', async ({ owner, world, page }) => {
  test.setTimeout(45 * 60_000);
  const relay = world.forks.base!.relay;
  relay.set({ rate429: RATE_429, rateDrop: RATE_DROP });
  // A person presses the page's own retry when it offers one; nothing else.
  const retry = page.getByRole('button', { name: /^(Check again|Check now|Try again|Retry)$/ });
  await page.addLocatorHandler(retry, async () => { await retry.first().click().catch(() => {}); }, { noWaitAfter: true, times: 200 });

  const stuck: string[] = [];
  const step = async (name: string, fn: () => Promise<unknown>) => {
    if (stuck.length) return;
    try {
      await fn();
    } catch (e) {
      const shown = (await page.locator('body').innerText().catch(() => '')).replace(/\s+/g, ' ').slice(0, 300);
      stuck.push(`with ${RATE_429 * 100}% 429s and ${RATE_DROP * 100}% drops, setup does not get past “${name}”: ${String((e as Error).message).replace(/\x1b\[[0-9;]*m/g, '').split('\n')[0].slice(0, 160)}. Shown: ${shown}`);
    }
  };

  await step('access code', async () => { await owner.open(); await owner.accessCode(); });
  await step('connect wallet', () => owner.connectWallet().then(() => owner.continueWithWallet()));
  await step('agent wallet and backup', () => owner.createAgentWalletAndBackup());
  await step('fund the agent', () => owner.fundAgent());
  await step('create the Safe', async () => {
    const safe = await eventually('Orbit to record the new Safe', () => safeOf(world, 'base'), 600_000);
    expect(await isOwner(world, 'base', safe, OWNER)).toBe(true);
  });
  await step('package choice', () => owner.choosePackages());
  await step('limits', () => owner.limits('1000', 'Cautious'));
  await step('sign the limits', () => owner.signSetupApproval());
  await step('approve the setup', () => owner.approveBatch());
  await step('setup done with protection on', () => eventually('Orbit to finish setup with protection on', async () => (await setupDoneByOrbit(world, 'base').catch(() => false)) || null, 900_000));
  if (!stuck.length) expect(await moduleEnabled(world, 'base', safeOf(world, 'base')!)).toBe(true);

  note('faults', `${relay.injected.length} of ${relay.methods.length} requests refused or dropped`);
  expect(relay.injected.length, 'the relay did inject faults').toBeGreaterThan(0);

  const ready = stuck.length ? null : await owner.readyOnceOrbitIsDone();
  const faults = [
    ...stuck,
    ...owner.faults,
    ...(!ready || ready.byItself ? [] : [`Orbit reports setup done and protection on, but the page does not reach ready within 3 minutes${ready.afterReload ? ' (a reload does)' : ', nor after a reload'}. Shown: ${ready.shown}`]),
  ];
  knownFaults(faults);
});
