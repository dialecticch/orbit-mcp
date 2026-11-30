import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import {consoleCall} from '../api';
import type {WizardState} from './types';
import type {Envelope} from './envelope';
const fixture=vi.hoisted(()=>({saved:false,keys:false}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({error:null,data:{recovery_backup:{required:fixture.keys,saved_by_user:fixture.saved,keys:fixture.keys?[{role:'operator',address:'0x'+'2'.repeat(40)}]:[]}}})}));
vi.mock('./RecoveryBackup',async o=>({...await o<typeof import('./RecoveryBackup')>(),RecoveryBackup:({onSaved}:{onSaved:()=>void})=><button data-action="ack-backup" onClick={()=>{fixture.saved=true;onSaved();}}>Saved backup</button>}));
vi.mock('./StopFund',()=>({StopFund:({address}:{address:string})=><div data-stop="fund">{address}</div>,fundedAccess:()=>null}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;fixture.saved=false;fixture.keys=false;vi.resetAllMocks();(await import('./StopKeystore')).clearKeystoreBackup();});
it.each(['acknowledgement','reconnect'])('resumes the live rail after reparented recovery through %s',async action=>{
 const operator='0x'+'2'.repeat(40);let backendHasKey=false;
 const readRail=vi.fn(async():Promise<Envelope>=>{
  const rail:WizardState={operator:backendHasKey?operator:null,safe:null,tier:null,first_swap:null,payment_modes:['operator_pays'],complete:false,current_stage_id:'operator_ready',stages:[{id:'operator_ready',label:'Wallet',authority:'auto',status:backendHasKey?{kind:'waiting',on:'Fund native gas',actor:'user'}:{kind:'could_not_observe',why:'No active signer',actor:'kit'}}]};
  return {outcome:'rail',chain:'base',rail};
 });
 vi.mocked(consoleCall).mockImplementation(async(name)=>{
  if(name==='create_operator_keystore'){backendHasKey=true;return {role:'operator',address:operator};}
  if(name==='refresh_state')return {config:'unchanged',signer:null};
  return {};
 });
 const integration={key:'fresh',readRail,review:vi.fn(()=>null),afterExecution:vi.fn(()=>null)};
 const page=()=> <LiveWizard chain="base" token="test" presets={{unavailable:'fixture'}} integration={integration}/>;
 await act(async()=>{view=create(page());});
 await act(async()=>view!.root.findByProps({'data-action':'create-operator-keystore'}).props.onClick());
 const pausedReadCount=readRail.mock.calls.length;
 // A separate setup-status observation sees keys before the paused rail.
 fixture.keys=true;await act(async()=>view!.update(page()));
 expect(view!.root.findByProps({'data-action':'ack-backup'})).toBeDefined();
 expect(readRail).toHaveBeenCalledTimes(pausedReadCount);
 if(action==='acknowledgement')await act(async()=>view!.root.findByProps({'data-action':'ack-backup'}).props.onClick());
 else {
  // Reproduce an already acknowledged backup left on the old paused page:
  // the reconnect runs by itself, no button to find.
  fixture.saved=true;await act(async()=>view!.update(page()));
 }
 // The reconnect is automatic in both branches; let it settle.
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(readRail.mock.calls.length).toBeGreaterThan(pausedReadCount);
 expect(JSON.stringify(view!.toJSON())).not.toContain('Reconnect your agent wallet');
 expect(view!.root.findByProps({'data-stop':'fund'}).children).toEqual([operator]);
 expect(integration.review).not.toHaveBeenCalled();expect(integration.afterExecution).not.toHaveBeenCalled();
 expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='create_operator_keystore')).toHaveLength(1);
 expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='refresh_state')).toHaveLength(1);
});
