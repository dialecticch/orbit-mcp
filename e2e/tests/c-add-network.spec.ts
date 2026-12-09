import { test, expect, knownFaults, note } from '../src/fixtures.js';
import { OWNER, type Chain } from '../src/world.js';
import { firstSetupOnThePage, setupDoneByOrbit } from '../src/onboard.js';
import { eventually, isOwner, moduleEnabled, safeOf } from '../src/chain.js';

test.use({ chains: ['base', 'mainnet', 'hyperevm'] });

/**
 * (c) Adding networks to an existing setup: a first setup on Base, then
 * Ethereum, then HyperEVM, each from Settings → Add a network. Orbit already
 * connects to each fork, so the page asks for no connection; HyperEVM, a
 * setup-plan network, adds its packages and a confirm. Each new
 * network's Safe sits at the Base Safe's address, is the owner's, and has the
 * module on; Orbit reports protection on for it.
 */
test('adding Ethereum and HyperEVM to a Base setup', async ({ owner, world }) => {
  test.setTimeout(60 * 60_000);
  const base = await firstSetupOnThePage(owner, world);
  const faults: string[] = [];

  for (const [network, chain] of [['Ethereum', 'mainnet'], ['HyperEVM', 'hyperevm']] as const) {
    if (faults.some(f => f.startsWith('stopped'))) break;
    await test.step(`add ${network}`, async () => {
      const started = await owner.startAddingNetwork(network).catch((e: Error) => e);
      if (started instanceof Error) {
        if (!/opens on another setup's last screen/.test(started.message)) throw started;
        faults.push(`stopped at ${network}`);
        return;
      }
      const { ownerShown } = started;
      if (!ownerShown) faults.push(`${network}: the owners screen says the owner addresses come from the Base wallet, but shows none (the address field is empty)`);
      const finished = await owner.finishAddingNetwork(network).catch((e: Error) => e);
      if (finished instanceof Error) {
        if (!/asks for a connection Orbit already has/.test(finished.message)) throw finished;
        faults.push(`stopped at ${network}`);
        return;
      }
      const safe = await eventually(`Orbit to record the ${network} Safe`, () => safeOf(world, chain as Chain), 600_000);
      expect(safe.toLowerCase(), `${network} Safe at the Base Safe's address`).toBe(base.toLowerCase());
      expect(await isOwner(world, chain as Chain, safe, OWNER)).toBe(true);
      const done = await eventually(`Orbit to finish ${network} with protection on`, async () => (await setupDoneByOrbit(world, chain as Chain).catch(() => false)) || null, 900_000).catch((e: Error) => e);
      if (done instanceof Error) {
        const shown = (await owner.page.locator('body').innerText()).replace(/\s+/g, ' ').slice(0, 200);
        faults.push(`${network}: ${done.message} (setup batch executed: module on = ${await moduleEnabled(world, chain as Chain, safe)}). Shown: ${shown}`);
        return;
      }
      expect(await moduleEnabled(world, chain as Chain, safe)).toBe(true);
      const back = owner.button(/^Back to (Settings|Overview)$/);
      if (await back.isVisible()) await back.click();
    });
  }
  faults.unshift(...owner.faults);
  knownFaults(faults);
});
