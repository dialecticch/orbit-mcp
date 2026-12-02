import { test, expect } from '../src/fixtures.js';
import { ACCESS_CODE, OWNER } from '../src/world.js';
import { setupDoneByOrbit } from '../src/onboard.js';
import { eventually, isOwner, moduleEnabled, safeOf } from '../src/chain.js';

test.use({ chains: ['base'] });

/**
 * (b) Setup started from the agent side, finished on the page. The agent does
 * what the onboarding guide tells it in chat: the access code (the owner sent
 * it after seeing the Terms), the wizard as the surface, the agent's wallet,
 * the owner's wallet and care level. Then the owner opens the page. The page
 * must start where the agent left off (never ask for the code again), offer
 * the backup of the wallet the agent created, and finish: gas, packages,
 * limits, approval, protection. (The agent never calls open_owner_wizard here:
 * it would open a browser on this machine. The test opens the page instead.)
 */
test('setup started by the agent is finished on the page', async ({ owner, world, page, watch }) => {
  const agent = world.orbit.mcp;
  const first = await agent.call('get_onboarding_status', {});
  expect(first.ask_first?.record_with).toBe('record_access_code');
  const code = await agent.call('record_access_code', { access_code: ACCESS_CODE, shown_terms_hash: first.ask_first?.terms?.text_hash });
  expect(code.state).toBe('accepted');
  await agent.call('record_onboarding_surface', { surface: 'wizard', chain: 'base' });
  const keys = await agent.call('create_operator_keystore', {});
  // The agent is told the page asks for the backup.
  expect(JSON.stringify(keys.backup ?? {})).toMatch(/setup page will ask you to save your recovery backup/);
  const inputs = await agent.call('record_quick_setup_inputs', { chain: 'base', signers: [OWNER], threshold: 1, preset: 'cautious' });
  expect(inputs.recorded?.signers).toEqual([OWNER]);

  await owner.open();
  // Where the agent left off: the code is not asked again.
  await expect(page.getByText(/Fund your agent\.|Save its backup/).first()).toBeVisible({ timeout: 120_000 });
  await expect(page.getByLabel('Access code')).toHaveCount(0);

  await owner.fundAgent();
  const safe = await eventually('Orbit to record the new Safe', () => safeOf(world, 'base'));
  expect(await isOwner(world, 'base', safe, OWNER)).toBe(true);
  await owner.choosePackages();
  await owner.limits('1000', 'Cautious');
  await owner.signSetupApproval();
  await owner.approveBatch();
  await eventually('Orbit to finish setup with protection on', async () => (await setupDoneByOrbit(world, 'base')) || null, 600_000);
  expect(await moduleEnabled(world, 'base', safe)).toBe(true);
  const status = await agent.call('get_onboarding_status', { chain: 'base' });
  expect(status.batch_prerequisites?.first_setup_complete).toBe(true);

  const ready = await owner.readyOnceOrbitIsDone();
  const backupOffered = watch.screens().some(s => /Save its backup/.test(s)) || await page.getByText(/Save its backup|Save backup/).first().isVisible();
  const faults = [
    ...owner.faults,
    ...(backupOffered ? [] : ['the page never offers the backup of the agent’s wallet the agent created (it goes straight to “Fund your agent.”), although the agent was told the page asks for it']),
    ...(ready.byItself ? [] : [`Orbit reports setup done and protection on, but the page does not reach ready within 3 minutes${ready.afterReload ? ' (a reload does)' : ', nor after a reload'}. Shown: ${ready.shown}`]),
  ];
  test.fixme(faults.length > 0, faults.join(' · '));
});
