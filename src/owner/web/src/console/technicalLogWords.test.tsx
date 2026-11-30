import {describe,expect,it} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {historyItems} from './activityModel';
import {ActivityHistory,hasDetails} from './LedgerPanel';
import {actionLabel} from './ActivityEntry';
import type {EventsList,ExecutionRow} from '../api';

// The technical log doesn't repeat an action as its chain event, shows "Transaction details" only with something in them, and
// says an approval as what it allows.
describe('technical log',()=>{
 const x={idempotency_key:'one',safe:'alpha',ts_unix:1_700_000_000,initiator:'agent',status:'confirmed'} as unknown as ExecutionRow;
 const ev=[{kind:'PositionManaged',block:9,tx_hash:'0x'+'b'.repeat(64),initiator:'module',payload:{},ts:1_700_000_000}] as unknown as EventsList['events'];
 const hash='0x'+'b'.repeat(64);
 it('a position-updated event of an Orbit action is that action, one row',()=>{
  const items=historyItems([{...x,tx_hash:hash.toUpperCase().replace('0X','0x')} as ExecutionRow],[],ev);
  expect(items).toHaveLength(1);
  expect(items[0].execution).toBeDefined();
 });
 // The technical log is the owner's audit trail.
 it('a position change Orbit didn\'t make is shown and flagged',()=>{
  const items=historyItems([x],[],ev);
  expect(items).toHaveLength(2);
  const e=items.find(i=>i.event)!;
  expect(e.label).toBe('A position changed with no matching Orbit action');expect(e.flagged).toBe(true);
  const html=renderToStaticMarkup(<ActivityHistory items={items} category={e.category}/>);
  expect(html).toContain('Check');expect(html).toContain('no matching Orbit action');
 });
 it('an event with no transaction is shown',()=>{
  const items=historyItems([x],[],[{...ev[0],tx_hash:null}] as unknown as EventsList['events']);
  expect(items.filter(i=>i.event)).toHaveLength(1);expect(items.find(i=>i.event)!.flagged).toBe(true);
 });
 it('no empty details',()=>{
  const items=historyItems([x],[],[]);
  expect(hasDetails(items[0])).toBe(false);
  const html=renderToStaticMarkup(<ActivityHistory items={items} category="actions"/>);
  expect(html).not.toContain('Transaction details');
  expect(hasDetails({...items[0],hash:'0x'+'c'.repeat(64)})).toBe(true);
 });
 it('an approval says what it allows',()=>{
  expect(actionLabel('harvest','approve spender · Subscription — pro')).toBe('Allow payment for your Pro plan');
  expect(actionLabel('harvest','approve_spender · USDC')).toBe('Allow spending of USDC');
  expect(actionLabel('swap','Swap')).toBe('Swap');
 });
});
