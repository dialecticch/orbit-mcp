import {readFileSync} from 'node:fs';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {SetupReview} from './SetupReview';
import {Erc20Allowlist} from './Erc20Allowlist';
import {ProductionSetupAdapter} from './ProductionSetupAdapter';
import {createSetupTransports} from './productionSetupTransport';
import type {ProductionSetupProps,SetupContext} from './setupIntegration';
import type {OnboardingStatus} from '../api';
import type {WizardState} from './types';
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
const fixture=vi.hoisted(()=>({status:null as OnboardingStatus|null,rail:null as WizardState|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},lastSeen:0,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./SetupCredential',()=>({SetupCredential:()=> <p data-test-credential>Credential payment step</p>}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null})}));
const safe='0x'+'4'.repeat(40),module='0x'+'5'.repeat(40),operator='0x'+'3'.repeat(40);
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.clearAllMocks();});
it.each(['ready','unknown','active','unconfirmed'] as const)('preserves the real pending proposer continuation and run guards: %s',async kind=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 // A reduced scoped rail with canonical dummy identities. The indexed Safe has no delegate: pending/auto is runnable, not service waiting.
 const wire={outcome:'rail',chain:'base',setup_scope:{chain:'base',chain_id:8453,safe:'base-safe',address:safe,module,source_safe:null,source_address:null,source_chain_id:null},rail:{safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'proposer_set',stages:[
  ...['collect_inputs','operator_ready','safe_deployed','module_deployed'].map(id=>({id,label:id,status:{kind:'done'},authority:'auto'})),
  {id:'proposer_set',label:'Register the operator as proposer',status:kind==='unknown'?{kind:'could_not_observe',why:'Service could not verify registration',actor:'curator'}:kind==='active'?{kind:'active'}:{kind:'pending'},authority:'auto'},
  {id:'ownership_transferred',label:'Hand the Safe to your signers',status:{kind:'pending'},authority:'auto'}]}};
 const {transport:reader}=createSetupTransports('test',vi.fn().mockResolvedValue(new Response(JSON.stringify(wire))));
 const decoded=await reader.readRail({chain:'base',chainId:8453},new AbortController().signal);
 if(decoded.outcome!=='rail')throw new Error('Expected scoped rail');fixture.rail=decoded.rail;
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'base',safe_address:safe,package_selection_confirmed:true,credential_saved:true,catalog_access_available:true,setup_plan:{package_ids:[]}}} as unknown as OnboardingStatus;
 vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
 let finish!:()=>void;const pending=new Promise<void>(resolve=>{finish=resolve;});
 const run=vi.fn(async(_context:SetupContext)=>{await pending;return {};});
 const lastRun=kind==='unconfirmed'?{chain:'base',exists:true,stopped_state:'proposer_set',stopped:'broadcast not confirmed',broadcast:{step:'proposer_set',state:'unconfirmed',tx_hash:'0xabc'}}:{chain:'base',exists:true,stopped_state:'proposer_set',stopped:"proposer_set could not be determined, so it is NOT being run: the chain could not be read, so whether this step already happened is unknown (NOT 'it did not'): the tx-service has not indexed 0x4444444444444444444444444444444444444444 yet, so whether the operator is a registered proposer for it cannot be answered \u2014 this is a WAIT, not a no; the Safe exists on chain and the service will catch up"};
 const props={route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{run,readLastRun:async()=>lastRun}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
 expect(run).not.toHaveBeenCalled();
 const button=()=>view!.root.findAllByType('button').find(b=>b.children.includes('Continue setup'));
 if(kind==='ready'){
  // An automatic proposer step is a row in the running list, not its own screen. Without the remembered setup click it waits
  // for one Continue setup; one click runs it once.
  expect(JSON.stringify(view!.toJSON())).toContain('Proposer access');
  expect(JSON.stringify(view!.toJSON())).not.toContain('Register your agent as proposer');
  expect(button()).toBeDefined();expect(button()!.props.disabled).toBeFalsy();
  const click=button()!.props.onClick;
  await act(async()=>{click();click();});
  expect(run).toHaveBeenCalledOnce();expect(run.mock.calls[0][0]).toMatchObject({chain:'base',chainId:8453});
  expect(!button()||button()!.props.disabled).toBe(true);
  await act(async()=>finish());
 }else{
  expect(!button()||button()!.props.disabled).toBe(true);expect(run).not.toHaveBeenCalled();
 }
});

it('withdraws credential routing when a fresh post-handoff rail requires retained-owner registration',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
 const base={outcome:'rail',chain:'base',setup_scope:{chain:'base',chain_id:8453,safe:'base-safe',address:safe,module,source_safe:null,source_address:null,source_chain_id:null},rail:{safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'mandate_signed',stages:[
  ...['collect_inputs','operator_ready','safe_deployed','module_deployed','ownership_transferred','proposer_set'].map(id=>({id,label:id,status:{kind:'done'},authority:'auto'})),
  {id:'mandate_signed',label:'Review setup',status:{kind:'pending'},authority:'needs_owner_signature'}]}};
 const decode=async(wire:unknown)=>{const {transport}=createSetupTransports('test',vi.fn().mockResolvedValue(new Response(JSON.stringify(wire))));const result=await transport.readRail({chain:'base',chainId:8453},new AbortController().signal);if(result.outcome!=='rail')throw new Error('Expected scoped rail');return result.rail;};
 fixture.rail=await decode(base);fixture.status={batch_prerequisites:{chain:'base',safe_address:safe,package_selection_confirmed:true,credential_saved:false,catalog_access_available:false,setup_plan:{package_ids:[]},handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:1}}} as unknown as OnboardingStatus;
 const run=vi.fn();const props={route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{run,readLastRun:async()=>({chain:'base',exists:false})}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});expect(JSON.stringify(view!.toJSON())).toContain('Credential payment step');
 fixture.rail=await decode({...base,rail:{...base.rail,current_stage_id:'ownership_transferred',stages:base.rail.stages.map(stage=>stage.id==='ownership_transferred'?{...stage,status:{kind:'pending'}}:stage)}});
 await act(async()=>{view!.update(<ProductionSetupAdapter {...props}/>);});expect(JSON.stringify(view!.toJSON())).not.toContain('Credential payment step');
 fixture.rail=await decode({...base,rail:{...base.rail,current_stage_id:'proposer_set',stages:base.rail.stages.map(stage=>stage.id==='proposer_set'?{...stage,status:{kind:'waiting',actor:'user',on:'The new owner must add the agent as proposer.'}}:stage)}});
 await act(async()=>{view!.update(<ProductionSetupAdapter {...props}/>);});
 // The proposal-key step shows once it has held a moment.
 await act(async()=>{await new Promise(r=>setTimeout(r,1100));});
 // First setup never shows the proposal-key screen; nothing runs by itself.
 const text=JSON.stringify(view!.toJSON());expect(text).not.toContain('Credential payment step');expect(text).not.toContain('Approve Orbit’s proposal key once');expect(run).not.toHaveBeenCalled();
 fixture.rail=await decode({...base,rail:{...base.rail,stages:base.rail.stages.map(stage=>stage.id==='proposer_set'?{...stage,status:{kind:'skipped',reason:'Explicit owner export selected'}}:stage)}});
 await act(async()=>{view!.update(<ProductionSetupAdapter {...props}/>);});expect(JSON.stringify(view!.toJSON())).toContain('Credential payment step');expect(run).not.toHaveBeenCalled();

});

it('keeps the ratified existing-Safe shortened rail eligible after owner registration',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
 const samples=JSON.parse(readFileSync(new URL('../../../../../testdata/wizard-driver-contract/samples.json',import.meta.url),'utf8'));
 const adopted=samples.samples.mid_rail_entry_shortened.payload;
 const address=adopted.stages.find((s:{id:string})=>s.id==='safe_found').receipt.detail.safe;
 expect(adopted.stages.some((s:{id:string})=>s.id==='ownership_transferred')).toBe(false);
 const wire={outcome:'rail',chain:'base',setup_scope:{chain:'base',chain_id:8453,safe:'existing-safe',address,module,source_safe:null,source_address:null,source_chain_id:null},rail:{...adopted,current_stage_id:'mandate_signed',stages:adopted.stages.map((s:{id:string})=>s.id==='proposer_set'?{...s,status:{kind:'done'}}:s)}};
 const {transport}=createSetupTransports('test',vi.fn().mockResolvedValue(new Response(JSON.stringify(wire))));const decoded=await transport.readRail({chain:'base',chainId:8453},new AbortController().signal);if(decoded.outcome!=='rail')throw new Error('Expected scoped existing rail');fixture.rail=decoded.rail;
 fixture.status={recovery_backup:{required:false,saved_by_user:true},batch_prerequisites:{chain:'base',safe_address:address,package_selection_confirmed:true,credential_saved:false,catalog_access_available:false,setup_plan:{package_ids:[]}}} as unknown as OnboardingStatus;
 const run=vi.fn();const props={route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{run,readLastRun:async()=>({chain:'base',exists:false})}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});expect(JSON.stringify(view!.toJSON())).toContain('Credential payment step');expect(run).not.toHaveBeenCalled();
});


it('clears an earlier preparation report only when new ERC20 inputs are explicitly reviewed',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
 fixture.rail={safe,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'batch_ready',stages:[{id:'safe_deployed',label:'Safe deployed',status:{kind:'done'},authority:'auto'},{id:'proposer_set',label:'Proposer',status:{kind:'done'},authority:'auto'},{id:'batch_ready',label:'Review setup',status:{kind:'pending'},authority:'auto'}]} as unknown as WizardState;
 fixture.status={batch_prerequisites:{chain:'base',safe_address:safe,can_generate:false,package_selection_confirmed:true,credential_saved:true,catalog_access_available:true,setup_plan:{package_ids:[]}}} as unknown as OnboardingStatus;
 const run=vi.fn(async()=>({corridor:{packages:[{package_id:'dialectic/starter-kit',ok:false,error:'catalog HTTP 401: historical attempt'}]}}));
 const context={chain:'base',chainId:8453,destination:{safe:'base-safe',address:safe,chain:'base',chainId:8453}} as SetupContext;
 const props={route:{page:'setup'},context,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{run,readLastRun:async()=>({chain:'base',exists:false}),recoverBatch:async()=>null}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
 // Preparing starts by itself (nothing is sent or paid); its failure is the earlier report.
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(run).toHaveBeenCalledOnce();
 expect(view!.root.findByType(SetupReview).props.live.preparationError).toBe('Your packages could not be prepared. They are saved; try again in a moment.');
 fixture.status.batch_prerequisites!.setup_plan!.package_ids=['dialectic/erc20-transfers'];
 await act(async()=>{view!.update(<ProductionSetupAdapter {...props}/>);});
 const editor=view!.root.findByType(Erc20Allowlist);
 // Nothing re-runs while the user is on the transfers screen.
 expect(run).toHaveBeenCalledOnce();
 const skipped={chain:'base',draft:{revision:'confirmed-skip',skipped:true,entries:[]},confirmed:true};
 await act(async()=>{editor.props.onChanged(skipped);editor.props.onReviewed(skipped);});
 // The explicit review clears the earlier report; preparation then starts again by itself with the reviewed inputs.
 expect(run).toHaveBeenCalledTimes(2);
});

it('continues the corridor by itself at a pending proposer stage only after this session clicked Continue setup',async()=>{
 const storage=new Map<string,string>([[`orbit:setup-corridor:base:${operator}`,'yes']]);
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>storage.set(k,v),removeItem:(k:string)=>storage.delete(k)});
 vi.stubGlobal('localStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>storage.set(k,v),removeItem:(k:string)=>storage.delete(k)});
 const wire={outcome:'rail',chain:'base',setup_scope:{chain:'base',chain_id:8453,safe:'base-safe',address:safe,module,source_safe:null,source_address:null,source_chain_id:null},rail:{safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'proposer_set',stages:[
  ...['collect_inputs','operator_ready','safe_deployed','module_deployed'].map(id=>({id,label:id,status:{kind:'done'},authority:'auto'})),
  {id:'proposer_set',label:'Register the operator as proposer',status:{kind:'pending'},authority:'auto'},
  {id:'ownership_transferred',label:'Hand the Safe to your signers',status:{kind:'pending'},authority:'auto'}]}};
 const {transport:reader}=createSetupTransports('test',vi.fn().mockResolvedValue(new Response(JSON.stringify(wire))));
 const decoded=await reader.readRail({chain:'base',chainId:8453},new AbortController().signal);
 if(decoded.outcome!=='rail')throw new Error('Expected scoped rail');fixture.rail=decoded.rail;
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'base',safe_address:safe,package_selection_confirmed:true,credential_saved:true,catalog_access_available:true,setup_plan:{package_ids:[]}}} as unknown as OnboardingStatus;
 vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
 let finish!:()=>void;const pending=new Promise<void>(resolve=>{finish=resolve;});
 const run=vi.fn(async(_context:SetupContext)=>{await pending;return {};});
 const props={route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{run,readLastRun:async()=>({chain:'base',exists:false})}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
 expect(run).toHaveBeenCalledOnce();expect(run.mock.calls[0][0]).toMatchObject({chain:'base',chainId:8453});
 await act(async()=>finish());
 // Without the session's click, the same rail waits for one (covered by the 'ready' case above).
});

it('the owner shell form opens on Connect wallet once Start has carried the Safe choice',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
 const wire={outcome:'rail',chain:'base',setup_scope:{chain:'base',chain_id:8453,safe:null,address:null,module:null,source_safe:null,source_address:null,source_chain_id:null},rail:{safe:null,operator:null,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'collect_inputs',stages:[{id:'collect_inputs',label:'Your setup',status:{kind:'pending'},authority:'auto'}]}};
 const {transport:reader}=createSetupTransports('test',vi.fn().mockResolvedValue(new Response(JSON.stringify(wire))));
 const decoded=await reader.readRail({chain:'base',chainId:8453},new AbortController().signal);
 if(decoded.outcome!=='rail')throw new Error('Expected scoped rail');fixture.rail=decoded.rail;fixture.status={batch_prerequisites:null} as unknown as OnboardingStatus;
 const props={route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{run:vi.fn(),readLastRun:async()=>({chain:'base',exists:false})}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('"data-question":"connect"');expect(text).not.toContain('Your wallet, your choice');expect(text).not.toContain('Connect an existing wallet');
});

// The wallet is created but not saved yet, and its module comes with the owner's approval (skipped, no address).
describe('a created wallet that isn’t saved yet',()=>{
 const open=async(status:object,remembered:boolean,lastRun:object={chain:'base',exists:false})=>{
  const storage=new Map<string,string>(remembered?[[`orbit:setup-corridor:base:${operator}`,'yes']]:[]);
  const store={getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>{storage.set(k,v);},removeItem:(k:string)=>{storage.delete(k);}};
  vi.stubGlobal('sessionStorage',store);vi.stubGlobal('localStorage',store);vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
  const wire={outcome:'rail',chain:'base',setup_scope:{chain:'base',chain_id:8453,safe:null,address:safe,module:null,source_safe:null,source_address:null,source_chain_id:null},rail:{safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'proposer_set',stages:[
   ...['collect_inputs','operator_ready','safe_deployed'].map(id=>({id,label:id,status:{kind:'done'},authority:'auto'})),
   {id:'module_deployed',label:'Module',status:{kind:'skipped',reason:'It is created in the setup you approve.'},authority:'auto'},
   {id:'proposer_set',label:'Register the operator as proposer',status,authority:'auto'},
   {id:'ownership_transferred',label:'Hand the Safe to your signers',status:{kind:'pending'},authority:'auto'}]}};
  const {transport:reader}=createSetupTransports('test',vi.fn().mockResolvedValue(new Response(JSON.stringify(wire))));
  const decoded=await reader.readRail({chain:'base',chainId:8453},new AbortController().signal);
  if(decoded.outcome!=='rail')throw new Error('Expected scoped rail');fixture.rail=decoded.rail;
  fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'base',safe_address:null,package_selection_confirmed:true,credential_saved:true,catalog_access_available:true,setup_plan:{package_ids:[]}}} as unknown as OnboardingStatus;
  const run=vi.fn(async()=>new Promise<never>(()=>{}));
  const props={route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{run,readLastRun:async()=>lastRun}} as unknown as ProductionSetupProps;
  await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
  // The proposal-key step shows once it has held a moment.
  await act(async()=>{await new Promise(r=>setTimeout(r,1100));});
  return run;
 };
 const resume=()=>view!.root.findAllByType('button').find(b=>b.children.includes('Resume setup'));
 it('goes on by itself, once, after the Start click of this browser when the service answers',async()=>{
  const run=await open({kind:'pending'},true);
  expect(run).toHaveBeenCalledOnce();
 });
 it.each([['the service answers',{kind:'pending'}],['the service doesn’t answer',{kind:'could_not_observe',why:'no answer',actor:'curator',code:'unreachable'}]] as const)('without that click it waits for Resume setup, one run for a double press (%s)',async(_,status)=>{
  const run=await open(status,false);
  expect(run).not.toHaveBeenCalled();expect(resume()).toBeDefined();expect(resume()!.props.disabled).toBeFalsy();
  const click=resume()!.props.onClick;await act(async()=>{click();click();});
  expect(run).toHaveBeenCalledOnce();
 });
 it('with an unconfirmed send there is nothing to press and nothing runs',async()=>{
  const run=await open({kind:'pending'},true,{chain:'base',exists:true,stopped_state:'proposer_set',stopped:'broadcast not confirmed',broadcast:{step:'proposer_set',state:'unconfirmed',tx_hash:'0xabc'}});
  expect(!resume()||resume()!.props.disabled).toBe(true);expect(run).not.toHaveBeenCalled();
 });
});
