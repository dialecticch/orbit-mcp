import { test, expect, knownFaults, note } from '../src/fixtures.js';
import { OWNER } from '../src/world.js';
import { WALLET_NAME } from '../src/wallet.js';
import { setupDoneByOrbit } from '../src/onboard.js';
import { eventually, safeOf, isOwner, moduleEnabled, installed } from '../src/chain.js';

test.use({ chains: ['base'] });

/**
 * (a) First setup, all on the page: access code, wallet, the owner's own
 * connection, package choice with Gas Top Up, limits, the owner's signature,
 * the gas send, the setup batch from the wallet, protection, ready. The end
 * state is read from the fork and from Orbit, not from the page.
 */
test('first setup on the owner page reaches ready', async ({ owner, world }) => {
  await owner.countClicks();
  await owner.open();
  await owner.accessCode();
  await owner.connectWallet();
  await owner.ownConnection(world.forks.base!.relay.url);
  await owner.continueWithWallet();
  await owner.createAgentWalletAndBackup();
  await owner.fundAgent();

  // The Safe exists on the fork, owned by the owner's wallet alone.
  const safe = await eventually('Orbit to record the new Safe', () => safeOf(world, 'base'));
  expect(await isOwner(world, 'base', safe, OWNER)).toBe(true);

  await owner.choosePackages();
  await owner.limits('1000', 'Cautious');
  await owner.signSetupApproval();
  await owner.approveBatch();
  await eventually('Orbit to finish setup with protection on', async () => (await setupDoneByOrbit(world, 'base')) || null, 600_000);

  // DIA-4130: 10 clicks and 2 signatures (the limits, then the setup, from one “Approve with your wallet”). Counted
  // without this flow's own detours (its own connection, the package Change) and the gas send, which is a wallet
  // transaction counted apart. Any added click or signature fails here.
  const detours = ['Use your own network connection', 'Save connection', 'Change', 'Continue'];
  const send = /^Send .+ from your wallet$/;
  const path = owner.clicks.filter(c => !detours.includes(c) && !send.test(c));
  const pinned = [/^Accept Terms and continue$/, /^Connect wallet$/, new RegExp(WALLET_NAME), /^Continue with this wallet$/, /^Create my agent’s wallet$/,
    /^Download backup$/, /^I’ve saved it, continue$/, /^Start Orbit setup$/, /^Continue to approve$/, /^Approve with your wallet$/];
  expect(path, `the owner's clicks: ${path.join(' · ')}`).toHaveLength(10);
  pinned.forEach((p, i) => expect(path[i], `click ${i + 1}`).toMatch(p));
  expect(owner.signatures(), 'message signatures: the limits, then the setup').toBe(2);
  expect(owner.wallet.calls.filter(c => c.method === 'eth_signTypedData_v4')).toHaveLength(0);

  // The end state: the module is on, the chosen packages (Gas Top Up among them) are installed.
  expect(await moduleEnabled(world, 'base', safe)).toBe(true);
  expect(installed(world)).toContain('dialectic/gas-top-up');

  // The page says ready by itself once Orbit does.
  const page = await owner.readyOnceOrbitIsDone();
  const faults = [
    ...owner.faults,
    ...(page.byItself ? [] : [`Orbit reports setup done and protection on (watchdog healthy), but the page does not reach ready within 3 minutes${page.afterReload ? ' (a reload does)' : ', nor after a reload'}. Shown: ${page.shown}`]),
  ];
  knownFaults(faults);
});
