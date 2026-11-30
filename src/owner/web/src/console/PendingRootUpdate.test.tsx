import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
vi.mock('../api',()=>({consoleCall:vi.fn(),TOKEN:'test-token'}));
import {PendingRootUpdateCard,waitingRootUpdate} from './PendingRootUpdate';
import type {OnboardingStatus} from '../api';

// A reviewed permission update waiting for the owner shows in Pending changes with its Safe app link and file, never as an empty panel.
const update={state:'waiting' as const,primary_action:{url:'https://app.safe.global/apps/open?safe=base:0x1'},tx_builder_json:{transactions:[]}};
const status=(root_update:unknown)=>({safe:'base-safe',batch_prerequisites:{machine:'base-safe',root_update}} as unknown as OnboardingStatus);

describe('a waiting permission update',()=>{
 it('is read only for this Safe and only while it waits',()=>{
  expect(waitingRootUpdate(status(update),'base-safe')).toEqual(update);
  expect(waitingRootUpdate(status(update),'other-safe')).toBeNull();
  expect(waitingRootUpdate(status(undefined),'base-safe')).toBeNull();
  expect(waitingRootUpdate(null,'base-safe')).toBeNull();
 });
 it('offers the Safe app link and the file, in plain words',()=>{
  const html=renderToStaticMarkup(<PendingRootUpdateCard update={update} safe="base-safe"/>);
  expect(html).toContain('A permission update is waiting for you.');
  expect(html).toContain('href="https://app.safe.global/apps/open?safe=base:0x1"');
  expect(html).toContain('Download the file');
  expect(html).not.toMatch(/setAllowedInstrRoot|compose_root|safe_tx_hash/);
 });
 it('offers only the file when the link is not a plain https link',()=>{
  const html=renderToStaticMarkup(<PendingRootUpdateCard update={{...update,primary_action:{url:'javascript:alert(1)'}}} safe="base-safe"/>);
  expect(html).not.toContain('Open Safe app');
  expect(html).toContain('Download the file');
 });
});
