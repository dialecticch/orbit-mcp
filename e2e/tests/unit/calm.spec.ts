import { EventEmitter } from 'node:events';
import type { Page } from '@playwright/test';
import { expect, test } from '@playwright/test';
import { Calm } from '../../src/calm.js';

/** A page that only sends requests, and a connection whose faults are on or off. */
function setup() {
  const page = new EventEmitter(), faults: string[] = [];
  const calm = new Calm(page as unknown as Page, () => faults.push('off'), () => faults.push('on'));
  const ask = (path: string) => {
    const r = { url: () => `http://127.0.0.1/api/${path}` };
    page.emit('request', r);
    return (ok = true, read = true) => {
      page.emit('response', { request: () => r, ok: () => ok });
      if (read) page.emit('requestfinished', r);
    };
  };
  const press = async (times: number, step = calm.before()) => {
    for (let k = 0; k < times; k++) { expect(await calm.allows(step)).toBe(true); calm.pressed(step); }
  };
  return { calm, faults, ask, press };
}

test('after three presses the open requests end first, then one press on a good connection leads on', async () => {
  const { calm, faults, ask, press } = setup();
  await press(3);
  const ends = ask('console/run_quick_setup'), waits = calm.allows(calm.before());
  await new Promise(r => setTimeout(r, 500));
  expect(faults).toEqual(['off']);
  expect(await calm.allows(calm.before()), 'nothing is pressed while a request is open').toBe(false);
  ends();
  expect(await waits).toBe(false);
  await press(1);
  ask('console/present_batch_for_signing');
  expect(faults).toEqual(['off', 'on']);
  expect(calm.before()).toBe('send up to the wallet');
  calm.fail();
});

test('an answer the page never reads to its end holds nothing up', async () => {
  const { calm, faults, ask, press } = setup();
  ask('onboarding/protection-ack')(true, false);
  await press(3);
  const waits = calm.allows(calm.before());
  expect(await Promise.race([waits.then(() => 'through'), new Promise(r => setTimeout(() => r('held up'), 1_000))])).toBe('through');
  expect(await calm.allows(calm.before())).toBe(true);
  expect(faults).toEqual(['off']);
});

test('a request of the step itself holds the press back until it has ended', async () => {
  const { calm, faults, ask, press } = setup();
  ask('console/present_batch_for_signing')(false);
  await press(3);
  const answer = ask('console/present_batch_for_signing'), waits = calm.allows(calm.before());
  answer(false, false);
  await new Promise(r => setTimeout(r, 500));
  expect(await calm.allows(calm.before()), 'answered, but not ended').toBe(false);
  answer(false);
  expect(await waits).toBe(false);
  expect(await calm.allows(calm.before())).toBe(true);
  expect(faults).toEqual(['off']);
});

test('a press on a good connection that brings the button back fails the test', async () => {
  test.setTimeout(30_000);
  const { calm, faults, ask, press } = setup();
  ask('console/present_batch_for_signing')();
  await press(3);
  expect(await calm.allows(calm.before())).toBe(false);
  await press(1);
  const ends = ask('console/present_batch_for_signing');
  expect(await calm.allows(calm.before()), 'the request of that press is still open').toBe(false);
  ends(false);
  expect(await calm.allows(calm.before()), 'the page may still go on by itself').toBe(false);
  calm.fail();
  await new Promise(r => setTimeout(r, 10_500));
  expect(await calm.allows(calm.before())).toBe(false);
  expect(() => calm.fail()).toThrow(/did not lead on/);
  expect(faults, 'the faults stay off').toEqual(['off']);
});

test('the signed approval is asked four times at most, the last one on a good connection', async () => {
  const { calm, faults, ask, press } = setup();
  ask('console/submit_batch_signature')(false);
  expect(calm.before()).toBe('send the signed approval');
  await press(2);
  expect(await calm.allows(calm.before())).toBe(false);
  await press(1);
  ask('console/submit_batch_signature')();
  expect(faults).toEqual(['off', 'on']);
  expect(calm.before()).toBe(null);
});

test('“Finish” is through once the page asks about protection', async () => {
  const { calm, faults, ask, press } = setup();
  ask('console/submit_batch_signature')();
  await press(3, 'Finish');
  expect(await calm.allows('Finish')).toBe(false);
  await press(1, 'Finish');
  ask('onboarding/finalize')();
  expect(faults).toEqual(['off']);
  ask('console/get_protection_plan');
  expect(faults).toEqual(['off', 'on']);
});
