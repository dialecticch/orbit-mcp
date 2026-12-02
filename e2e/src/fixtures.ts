import { writeFileSync } from 'node:fs';
import { test as base, expect } from '@playwright/test';
import { Owner } from './owner.js';
import { installWallet, type TestWallet } from './wallet.js';
import { Watch } from './watch.js';
import { missing, startWorld, type Chain, type World } from './world.js';

export interface WorldOptions { chains: Chain[]; billing: string }

/**
 * A flow's fixtures: its own forks, curator and Orbit (`world`), the test
 * wallet in the browser, the generic screen checks (`watch`) and the owner.
 * A flow whose networks have no RPC configured is skipped with the reason.
 *
 * After every flow the generic findings are asserted: no technical text on
 * any screen, no console error, no step back without a user action, no loop.
 * The screens seen and Orbit's API refusals are attached to the report.
 */
export const test = base.extend<WorldOptions & { world: World; wallet: TestWallet; watch: Watch; owner: Owner }>({
  chains: [['base'], { option: true }],
  billing: ['free', { option: true }],
  world: async ({ chains, billing }, use, info) => {
    const why = missing(chains);
    info.skip(why !== null, why ?? '');
    const w = await startWorld({ chains, billing, name: info.title.replace(/\W+/g, '-').slice(0, 40) });
    try {
      await use(w);
    } finally {
      await w.stop();
    }
  },
  wallet: async ({ context, world }, use) => {
    await use(await installWallet(context, world));
  },
  watch: async ({ page }, use, info) => {
    const watch = new Watch(page);
    await watch.start();
    await use(watch);
    await watch.stop();
    writeFileSync(info.outputPath('screens.txt'), watch.screens().join('\n'));
    writeFileSync(info.outputPath('api-refusals.txt'), watch.apiErrors.join('\n'));
    writeFileSync(info.outputPath('generic-findings.txt'), watch.findings().join('\n'));
    writeFileSync(info.outputPath('annotations.txt'), info.annotations.map(a => `${a.type}: ${a.description ?? ''}`).join('\n'));
    await info.attach('screens.txt', { body: watch.screens().join('\n'), contentType: 'text/plain' });
    await info.attach('api-refusals.txt', { body: watch.apiErrors.join('\n') || '(none)', contentType: 'text/plain' });
    const findings = watch.findings();
    if (findings.length) await info.attach('generic-findings.txt', { body: findings.join('\n'), contentType: 'text/plain' });
    // A flow marked fixme or failed already says why; the generic checks still run for every passing flow.
    if (info.status === 'passed') expect(findings, 'generic screen checks').toEqual([]);
  },
  owner: async ({ page, world, wallet, watch: _watch }, use) => {
    await use(new Owner(page, world, wallet));
  },
});

export { expect };
