import { expect } from '@playwright/test';
import type { Owner } from './owner.js';
import { eventually, isOwner, moduleEnabled, safeOf } from './chain.js';
import { CHAIN_ID, OWNER, type Chain, type World } from './world.js';

/** Orbit's own word that first setup on `chain` is done and protection watches the Safe. */
export async function setupDoneByOrbit(world: World, chain: Chain): Promise<boolean> {
  const st = await world.orbit.mcp.call('get_onboarding_status', { chain, detail: true }, 120_000).catch(() => null);
  if (!st) return false;
  const done = st.current_stage_id === 'done' || st.batch_prerequisites?.first_setup_complete === true;
  const protection = st.protection ?? st.batch_prerequisites?.protection;
  // The watchdog's own last cycle, healthy for this network's Safe (not only for another network's).
  const id = CHAIN_ID[chain];
  const healthy = protection?.cycle?.healthy === true
    && (protection.cycle.healthy_scopes ?? []).some((s: { chain_id?: number }) => s.chain_id === id);
  return done && healthy;
}

/**
 * The whole first setup on the page, for flows that start from a set-up
 * wallet (adding a network, the Pro plan). Flow (a) walks the same steps with
 * its own assertions. It waits for Orbit's own "done", then for the page's
 * ready screen (after “I’ll add funds later”), and leaves through “Open console”.
 */
export async function firstSetupOnThePage(owner: Owner, world: World): Promise<`0x${string}`> {
  await owner.open();
  await owner.accessCode();
  await owner.connectWallet();
  await owner.continueWithWallet();
  await owner.createAgentWalletAndBackup();
  await owner.fundAgent();
  const safe = await eventually('Orbit to record the new Safe', () => safeOf(world, 'base'));
  expect(await isOwner(world, 'base', safe, OWNER)).toBe(true);
  await owner.choosePackages();
  await owner.limits('1000', 'Cautious');
  await owner.signSetupApproval();
  await owner.approveBatch();
  await eventually('Orbit to finish setup with protection on', async () => (await setupDoneByOrbit(world, 'base')) || null, 600_000);
  expect(await moduleEnabled(world, 'base', safe)).toBe(true);
  // The page ends as a person sees it: “Fund your Orbit wallet.” (funds later), then “Your Orbit is ready.”, then
  // “Open console”. The ready screen has no “Back to Overview”; leaving through it skipped the page's own end.
  expect(await owner.readyOrFundLater(180_000), 'the page says “Your Orbit is ready.” once Orbit is done').toBe(true);
  await owner.button('Open console').click();
  return safe;
}
