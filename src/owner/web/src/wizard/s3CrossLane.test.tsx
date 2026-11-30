import {describe,expect,it,vi} from 'vitest';
import fs from 'node:fs';
import {renderToStaticMarkup} from 'react-dom/server';
import {RailView,proposerScreen} from './Wizard';
import {registrationFellBack} from './ProposerApprove';
const src=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');

// Cross-checks the page against the shapes of the setup stop flow.
describe('B5: a registration_* outcome goes to Approve with the file',()=>{
 it('reads only registration_* outcomes as the fallback to the file',()=>{
  expect(registrationFellBack('registration_refused')).toBe(true);
  expect(registrationFellBack('registration_unreachable')).toBe(true);
  expect(registrationFellBack('registered')).toBe(false);
 });
 it('the proposer screen and the review switch to the file on it',()=>{
  expect(src('./SetupProposer.tsx')).toMatch(/onOutcome=\{outcome=>\{if\(registrationFellBack\(outcome\)\)void exportBatch\(\);\}\}/);
  expect(src('./SetupReview.tsx')).toMatch(/onOutcome=\{outcome=>\{if\(registrationFellBack\(outcome\)&&transport\)void run\(async valid=>\{await transport\.selectTransport\(context,'owner_export'\)/);
 });
});
describe('M8: proposer_set skipped on the page route',()=>{
 it('a skipped proposer is never a screen; the next stage leads',()=>{
  expect(proposerScreen({id:'batch_proposed'} as never,{walletNotRecorded:false})).toBeNull();
 });
});
describe('M3: an unreadable agent gas reads "couldn\'t check", never "arrived"',()=>{
 it('operator_ready unknown shows the plain check-again card',()=>{
  const st={id:'operator_ready',label:'Fund your agent',authority:'auto',status:{kind:'could_not_observe',why:'x',actor:'kit'}} as never;
  const state={safe:null,operator:'0x'+'3'.repeat(40),complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'operator_ready',stages:[st]} as never;
  const html=renderToStaticMarkup(<RailView state={state} outcome={{outcome:'rail',chain:'base',rail:state} as never} presets={{unavailable:'x'}} lastSeen={null} onAdvance={vi.fn()} checking={false} settling={false} paused={false} onPauseUpdates={vi.fn()} runControl={null} workingLede={undefined}/>);
  expect(html).not.toContain('has arrived');
  expect(html).toContain('Orbit couldn’t check your agent’s wallet just now.');
 });
});
