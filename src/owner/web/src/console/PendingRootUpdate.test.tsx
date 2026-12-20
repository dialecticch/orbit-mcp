import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
vi.mock('../api',()=>({consoleCall:vi.fn(),TOKEN:'test-token'}));
import {PendingRootUpdateCard,waitingRootUpdate} from './PendingRootUpdate';
import type {OnboardingStatus} from '../api';
import {updateInFlightFor} from './updateInFlight';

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

// #367: the server's own sentence for the waiting update, bound to its reviewed batch (REMOVAL_PREPARED, word for word).
describe('#367: the waiting update says what it does',()=>{
 const removal="Once you approve this in your wallet, Orbit's signer is removed from your Hyperliquid account, and Orbit can no longer set stop-loss or take-profit orders for you.";
 it('shows the server sentence unchanged, between the title and the Safe app line',()=>{
  const html=renderToStaticMarkup(<PendingRootUpdateCard update={{...update,owner_sentence:removal}} safe="base-safe"/>);
  const at=(t:string)=>html.indexOf(t);
  expect(html).toContain(removal.replace("'",'&#x27;'));
  expect(at('A permission update is waiting for you.')).toBeLessThan(at('signer is removed from your Hyperliquid'));
  expect(at('signer is removed from your Hyperliquid')).toBeLessThan(at('Approve it in your Safe app'));
  expect(html).toContain('Download the file');
 });
 it('without a sentence from the server the card stays as today, no page-made sentence',()=>{
  const today=renderToStaticMarkup(<PendingRootUpdateCard update={update} safe="base-safe"/>);
  expect(renderToStaticMarkup(<PendingRootUpdateCard update={{...update,owner_sentence:null}} safe="base-safe"/>)).toBe(today);
  expect(renderToStaticMarkup(<PendingRootUpdateCard update={{...update,owner_sentence:''}} safe="base-safe"/>)).toBe(today);
  expect(today).not.toContain('data-update-sentence');
 });
 it('the download and file are unchanged by the sentence',()=>{
  const a=renderToStaticMarkup(<PendingRootUpdateCard update={update} safe="base-safe"/>);
  const b=renderToStaticMarkup(<PendingRootUpdateCard update={{...update,owner_sentence:removal}} safe="base-safe"/>);
  const actions=(h:string)=>h.slice(h.indexOf('Approve it in your Safe app'));
  expect(actions(b)).toBe(actions(a));
 });
 it('an update counts as in flight only for this Safe, while it waits or is executed',()=>{
  expect(updateInFlightFor(status(update),'base-safe')).toBe(true);
  expect(updateInFlightFor(status({state:'executed'}),'base-safe')).toBe(true);
  expect(updateInFlightFor(status(update),'other-safe')).toBe(false);
  expect(updateInFlightFor(status(undefined),'base-safe')).toBe(false);
  expect(updateInFlightFor(null,'base-safe')).toBe(false);
 });
});
