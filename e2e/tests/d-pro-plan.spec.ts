import { test, expect, knownFaults, note } from '../src/fixtures.js';
import { firstSetupOnThePage } from '../src/onboard.js';
import { giveUsdc } from '../src/world.js';

test.use({ chains: ['base'], billing: 'free' });

/**
 * (d) The Pro plan bought on Base. The owner, on Free with USDC in the
 * wallet, picks Pro on Billing, declines automatic renewal and starts the
 * payment; the page says the plan is activating. The curator then reports the
 * payment collected (the fixture's billing state, standing in for its pull),
 * the agent asks Orbit to check as the billing guide says (`check_now`), and
 * Billing must read Pro.
 *
 * No VAT checkout runs: a loopback catalog has no billing service, which is
 * Orbit's "no checkout needed" path.
 */
test('buying the Pro plan on Base', async ({ owner, world, page }) => {
  const safe = await firstSetupOnThePage(owner, world);
  // The owner's dollars in the wallet (the deposit itself is not under test here).
  await giveUsdc(world.forks.base!.url, safe, 100n);
  // The owner says it is funded; the agent reads the balances once, fresh, as the onboarding guide says.
  await world.orbit.mcp.call('get_balances', { safe: 'base-safe', fresh: true });

  await owner.nav('Billing');
  const plan = page.locator('[data-page="billing"] [data-cell="plan"]');
  await expect(plan).toContainText('Free');
  await owner.button('Change plan').click();
  await owner.button('Upgrade to Pro').click();
  await expect(page.getByText(/Your Base wallet, which holds 100 USDC/)).toBeVisible({ timeout: 60_000 });
  await owner.button('No, ask me each time').click();
  await owner.button('Continue').click();
  await expect(page.getByText('Activating your plan').first()).toBeVisible({ timeout: 120_000 });
  const start = owner.button('Start');
  // The approval step can move on by itself while it is pressed.
  if (await start.isVisible()) await start.click({ timeout: 10_000 }).catch(() => {});

  // The curator collects (fixture state), and the agent checks.
  await world.curator.setState({ state: 'current', safe, collect_outcome: 'pulled' });
  const quote = await world.orbit.mcp.call('present_subscription_quote', { safe: 'base-safe', tier: 'pro' }).catch((e: Error) => e);
  note('quote', quote instanceof Error ? quote.message.slice(0, 400) : JSON.stringify(quote).slice(0, 400));
  const checked = await world.orbit.mcp.call('check_now', { safe: 'base-safe', tier: 'pro' }).catch((e: Error) => e);
  note('check_now', checked instanceof Error ? checked.message.slice(0, 400) : JSON.stringify(checked).slice(0, 400));

  await owner.nav('Billing');
  const shown = await expect.poll(async () => (await plan.innerText().catch(() => '')).replace(/\s+/g, ' '), { timeout: 300_000 })
    .toMatch(/^Pro\b.*Paid and active/).then(() => true, () => false);
  const faults = [
    ...owner.faults,
    ...(shown ? [] : [`After the curator reports Pro current for this Safe and the agent ran check_now, Billing does not show Pro within 5 minutes. Shown: ${(await page.locator('body').innerText()).replace(/\s+/g, ' ').slice(0, 300)}; check_now: ${test.info().annotations.at(-1)?.description}`]),
  ];
  knownFaults(faults);
});
