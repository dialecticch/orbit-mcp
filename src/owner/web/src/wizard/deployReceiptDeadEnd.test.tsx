import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {proposerScreen,routeStage} from './Wizard';
import {Proposer} from './Proposer';
import type {WizardState} from './types';
// A deploy whose receipt could not be read: the wallet is on chain but not recorded, and Orbit's cursor rests on the
// skipped module step. The page shows the proposer step, so the route must follow it and offer Resume (#252).
const stage=(id:string,kind:string,authority='auto')=>({id,label:id,authority,receipt:null,status:{kind}});
const rail={current_stage_id:'module_deployed',operator:null,safe:null,stages:[
 stage('safe_deployed','done'),stage('module_deployed','skipped'),stage('ownership_transferred','done'),
 stage('proposer_set','pending'),stage('batch_signed','pending','needs_owner_signature')]} as unknown as WizardState;
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
describe('deployed wallet not recorded',()=>{
 it('routes to the proposer screen from the stage the page shows, not the skipped cursor',()=>{
  expect(proposerScreen(rail.stages.find(s=>s.id===rail.current_stage_id),{walletNotRecorded:true})).toBeNull();
  expect(routeStage(rail)?.id).toBe('proposer_set');
  expect(proposerScreen(routeStage(rail),{walletNotRecorded:true})).toBe('proposer');
 });
 it('an owner check that could not be read offers Check again, a read only',async()=>{
  const onRecheck=vi.fn();
  const st={id:'proposer_set',label:'Proposer',authority:'needs_owner_signature',receipt:null,status:{kind:'could_not_observe',why:'x'}} as never;
  await act(async()=>{view=create(<Proposer stage={st} safe={null} operator={null} owners={null} onRecheck={onRecheck}/>);});
  expect(JSON.stringify(view!.toJSON())).toContain('Could not verify who controls your wallet');
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Check again'))!.props.onClick());
  expect(onRecheck).toHaveBeenCalledOnce();
 });
});
