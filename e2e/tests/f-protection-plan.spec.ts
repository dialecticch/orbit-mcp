import { test, expect, knownFaults } from '../src/fixtures.js';
import { setupDoneByOrbit } from '../src/onboard.js';
import { eventually } from '../src/chain.js';

test.use({ chains: ['base'] });

/**
 * (f) The “Turn on protection.” screen in a real lane. A first setup normally turns protection on by itself, under
 * the setup approval. Here the network's fees rise past the approved ceiling once the owner has approved the setup
 * (the relay multiplies its fee answers), so Orbit may not turn it on without the owner and the page asks. Fees then
 * come back and the owner presses the screen's button; the end state is read from Orbit, as in (a).
 */
test('protection outside the setup approval is turned on from its own screen', async ({ owner, world }) => {
  const relay = world.forks.base!.relay;
  await owner.open();
  await owner.accessCode();
  await owner.connectWallet();
  await owner.ownConnection(relay.url);
  await owner.continueWithWallet();
  await owner.createAgentWalletAndBackup();
  await owner.fundAgent();
  await owner.choosePackages();
  await owner.limits('1000', 'Cautious');
  await owner.signSetupApproval();
  await owner.approveBatch();

  // Fees move after the approval: 4x what the fork quotes, past the ceiling (twice the gas price when approved).
  relay.set({ feeFactor: 4 });
  const shown = await owner.protectionPlan();
  expect(shown).toMatch(/Network fees moved since you approved your setup/);
  expect(shown).toMatch(/Nothing was sent\./);
  expect(await setupDoneByOrbit(world, 'base'), 'protection is not on before the owner turns it on').toBe(false);

  relay.clear();
  await owner.turnOnProtection();
  await eventually('Orbit to turn protection on after the owner pressed', async () => (await setupDoneByOrbit(world, 'base')) || null, 600_000);
  await owner.ready();
  knownFaults(owner.faults);
});
