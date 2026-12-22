import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test, expect, note } from '../src/fixtures.js';
import { OWNER, USDC_BASE, giveUsdc } from '../src/world.js';
import { eventually, isOwner, safeOf } from '../src/chain.js';
import { setupDoneByOrbit } from '../src/onboard.js';
import { Finish, nothingSentTwice } from '../src/finish.js';

test.use({ chains: ['base'] });

/**
 * (f) The setup went through on the network, but Orbit's own last step was refused and the page waits at “Finish”. The
 * agent's emergency stop isn't on yet, so Orbit refuses what the agent tries: a swap with a fresh quote, sent as a live
 * send, and an action of another kind. Nothing leaves the agent's wallet. After “Finish” the same swap goes through.
 */
test('until setup is finished Orbit refuses the agent’s actions, and the same swap goes through afterwards', async ({ owner, world }) => {
  test.setTimeout(30 * 60_000);
  const start = Number(BigInt(await world.rpc('base', 'eth_blockNumber')));
  const finish = new Finish(owner.page);
  await finish.refuseFirst();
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
  await expect(finish.button()).toBeEnabled({ timeout: 600_000 });
  await giveUsdc(world.forks.base!.url, safe, 100n);

  const raw = JSON.parse(readFileSync(join(world.state, 'keystore', 'operator.json'), 'utf8')).address as string;
  const agent = raw.startsWith('0x') ? raw : `0x${raw}`;
  const usdc = async () => BigInt(await world.rpc('base', 'eth_call', [{ to: USDC_BASE, data: `0x70a08231${safe.slice(2).toLowerCase().padStart(64, '0')}` }, 'latest']));
  const sent = async () => `${await world.rpc('base', 'eth_getTransactionCount', [agent, 'latest'])} ${await world.rpc('base', 'eth_getTransactionCount', [agent, 'pending'])}`;
  const call = (tool: string, args: Record<string, unknown>) => world.orbit.mcp.call(tool, { safe: 'base-safe', ...args }, 180_000).then(v => ({ ok: true, v }), (e: Error) => ({ ok: false, v: e.message as any }));
  const words = (v: unknown) => (typeof v === 'string' ? v : JSON.stringify(v)).replace(/\s+/g, ' ').slice(0, 900);

  /** A swap as an agent does it: quote, simulate, send. No target: the default is the live network. */
  const swap = async (when: string) => {
    const quote = await call('get_swap_quote', { input_token: 'USDC', output_token: 'WETH', amount: '1' });
    note(when, `quote: ${words(quote.v)}`);
    expect(quote.v?.quote_id, `${when}: Orbit gives a quote`).toBeTruthy();
    const spec = { kind: 'swap', quote_id: quote.v.quote_id };
    const sim = await call('simulate_action', { call: spec });
    note(when, `simulate: ${words(sim.v)}`);
    const receipt = String(sim.v?.sim_receipt?.id ?? 'none');
    const out = await call('execute_action', { call: spec, sim_receipt: receipt, idempotency_key: `swap-${when.replace(/\W+/g, '-')}` });
    note(when, `send: ${out.ok} ${words(out.v)}`);
    return { ...out, receipt };
  };

  const before = { sent: await sent(), usdc: await usdc() };
  const early = await swap('before Finish');
  const actions = await call('list_actions', {});
  note('before Finish', `actions: ${words(actions.v)}`);
  // No permissions are active yet, so Orbit lists no action; any name is refused for that reason before it is looked up.
  const name = /"qualified_name":"([^"]+)"/.exec(JSON.stringify(actions.v))?.[1] ?? 'none';
  const other = { kind: 'manage_position', mgmt_action: name, mgmt_params: {} };
  const otherSim = await call('simulate_action', { call: other });
  note('before Finish', `other action ${name}, simulate: ${words(otherSim.v)}`);
  const otherSend = await call('execute_action', { call: other, sim_receipt: String(otherSim.v?.sim_receipt?.id ?? 'none'), idempotency_key: 'other-before-finish' });
  note('before Finish', `other action, send: ${otherSend.ok} ${words(otherSend.v)}`);
  expect(early.ok, 'the swap is refused').toBe(false);
  expect(words(early.v)).toContain('Your emergency stop isn\'t on yet');
  expect(otherSend.ok, 'the other action is refused').toBe(false);
  expect(words(otherSend.v)).toContain('needs an instruction root, and this safe has none');
  expect({ sent: await sent(), usdc: await usdc() }, 'nothing left the agent’s wallet, nothing left the Safe').toEqual(before);
  await expect(finish.button(), 'the page still waits at “Finish”').toBeVisible();

  await eventually('Orbit to finish setup with protection on', async () => {
    await finish.pressIfShown();
    return (await setupDoneByOrbit(world, 'base').catch(() => false)) || null;
  }, 600_000);
  finish.check();
  const late = await swap('after Finish');
  expect(late.ok, 'the same swap goes through once protection is on').toBe(true);
  expect(await usdc(), 'the swap spent 1 USDC').toBe(before.usdc - 1_000_000n);
  await nothingSentTwice(world, 'base', start);
});
