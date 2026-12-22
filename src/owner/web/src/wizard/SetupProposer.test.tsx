import captured from '../console/fixtures/proposer-post-handoff-ui.json';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {SetupProposer} from './SetupProposer';
import {PREPARATION_COPY} from './envelope';
import {getSafeServiceSettings,saveSafeServiceSettings} from '../api';
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),getSafeServiceSettings:vi.fn(),saveSafeServiceSettings:vi.fn()}));
const keySettings={configured:false,source:'none' as const,editable:true,revision:'rev-1',origin:'https://api.safe.global',verification:'not_checked' as const};
vi.mocked(getSafeServiceSettings).mockResolvedValue(keySettings);
import {createSetupTransports} from './productionSetupTransport';
import type {LiveSetupContext,ScopedSetupTransport,SetupContext} from './setupIntegration';
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const context:SetupContext={chain:'base',chainId:8453,destination:{chain:'base',chainId:8453,safe:'base-safe',address:'0x'+'2'.repeat(40)}};
const live=()=>({rail:{operator:'0x'+'3'.repeat(40),stages:[{id:'proposer_set',status:{kind:'could_not_observe',why:'Safe service quota exhausted',actor:'curator',code:'monthly_quota'}}]},readiness:{handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:2}},running:false,awaitingConfirmation:false,recheck:vi.fn(),checkRequestStatus:vi.fn()} as unknown as LiveSetupContext);
it('keeps service recovery scoped and changes transport only after explicit export selection',async()=>{
 const state=live(),selectTransport=vi.fn().mockResolvedValue(undefined),transport={selectTransport} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupProposer context={context} live={state} transport={transport}/>);});
 expect(selectTransport).not.toHaveBeenCalled();expect(JSON.stringify(view!.toJSON())).toContain('Safe’s service is busy right now.');
 expect(view!.root.findAllByType('a').map(a=>a.props.href)).toEqual(['https://developer.safe.global/api-keys']);
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Try the service again'))!.props.onClick());
 expect(state.checkRequestStatus).toHaveBeenCalledOnce();expect(selectTransport).not.toHaveBeenCalled();
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Use owner export'))!.props.onClick());
 expect(selectTransport).toHaveBeenCalledExactlyOnceWith(context,'owner_export');expect(state.recheck).toHaveBeenCalledOnce();
});
it('ignores a completed export selection after the Safe context changes',async()=>{
 let resolve!:()=>void;const pending=new Promise<void>(r=>{resolve=r;});
 const state=live(),transport={selectTransport:vi.fn(()=>pending)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupProposer context={context} live={state} transport={transport}/>);});
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.includes('Use owner export'))!.props.onClick();});
 await act(async()=>{view!.update(<SetupProposer context={{chain:'mainnet',chainId:1}} live={state} transport={transport}/>);});
 await act(async()=>resolve());expect(state.recheck).not.toHaveBeenCalled();
});

it('resumes confirmed deployments from the stale placeholder state before offering export',async()=>{
 // Reduced serialized shape of a resume state: addresses are normalized to canonical dummies; incomplete rail.safe is null,
 // and deployment identity lives in setup_scope.
 const state=live();state.run=vi.fn().mockResolvedValue(undefined);
 const setup_scope={chain:'base',chain_id:8453,safe:null,address:'0x4444444444444444444444444444444444444444',module:'0x5555555555555555555555555555555555555555',source_safe:null,source_address:null,source_chain_id:null};
 const wire={outcome:'rail',chain:'base',setup_scope,rail:{safe:null,operator:'0x3333333333333333333333333333333333333333',complete:false,payment_modes:['operator_pays'],current_stage_id:'proposer_set',stages:[
  {id:'safe_deployed',label:'Deploy Safe',authority:'auto',status:{kind:'done'}},
  {id:'module_deployed',label:'Deploy module',authority:'auto',status:{kind:'done'}},
  {id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'could_not_observe',why:'Local Safe service HTTP 503',actor:'curator',code:'service_error'}}]}};
 const request=vi.fn().mockResolvedValue(new Response(JSON.stringify(wire)));
 const {transport}=createSetupTransports('test',request);
 const result=await transport.readRail({chain:'base',chainId:8453},new AbortController().signal);
 if(result.outcome!=='rail')throw new Error('Expected actual incomplete rail');
 // Owners verified human, service unreadable: no Safe-settings link competes with the one primary.
 state.rail=result.rail;state.readiness={handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:1}} as never;
 expect(state.rail.safe).toBeNull();
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={state}/>);});
 expect(view!.root.findAllByType('a')).toHaveLength(0);
 expect(JSON.stringify(view!.toJSON())).not.toContain('owner export');
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Resume setup'))!.props.onClick());
 expect(state.run).toHaveBeenCalledOnce();
 state.awaitingConfirmation=true;
 await act(async()=>{view!.update(<SetupProposer context={{chain:'base',chainId:8453}} live={state}/>);});
 expect(view!.root.findAllByType('button').find(b=>b.children.includes('Resume setup'))!.props.disabled).toBe(true);
});

it.each(['destination','chain','operator','zero-operator'] as const)('does not offer registration for an unbound proposer scope: %s',async mismatch=>{
 const state=live();state.run=vi.fn().mockResolvedValue(undefined);state.canRun=true;
 state.rail={...state.rail!,operator:mismatch==='operator'?null:mismatch==='zero-operator'?'0x'+'0'.repeat(40):'0x'+'3'.repeat(40),current_stage_id:'proposer_set',setupScope:{chain:'base',chain_id:8453,safe:'base-safe',address:context.destination!.address,module:'0x'+'5'.repeat(40),source_safe:null,source_address:null,source_chain_id:null},stages:[
  {id:'safe_deployed',label:'Safe',authority:'auto',status:{kind:'done'}},
  {id:'module_deployed',label:'Module',authority:'auto',status:{kind:'done'}},
  {id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'pending'}}]};
 state.readiness={safe_address:context.destination!.address} as LiveSetupContext['readiness'];
 const selected=mismatch==='destination'?{...context,destination:{...context.destination!,address:'0x'+'6'.repeat(40)}}:mismatch==='chain'?{...context,chain:'mainnet',chainId:1}:context;
 await act(async()=>{view=create(<SetupProposer context={selected} live={state}/>);});
 expect(view!.root.findAllByType('button').some(b=>b.children.includes('Continue setup'))).toBe(false);
 expect(JSON.stringify(view!.toJSON())).not.toContain('Register your agent as proposer');
 expect(state.run).not.toHaveBeenCalled();
});

it('keeps the captured downstream catalog runbook off the proposer step without hiding its own failure',async()=>{
 const preparationError=captured.dom.match(/- alert: "(.*)"/)?.[1];expect(preparationError).toContain('get_credential_quote');
 const state=live();state.preparationError=preparationError!;state.runError='Proposer status could not be refreshed. Check proposer status before continuing.';
 state.rail={...state.rail!,stages:[{id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'waiting',actor:'user',on:'The new owner must add the agent as proposer.'}}]};
 await act(async()=>{view=create(<SetupProposer context={context} live={state}/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Approve Orbit’s proposal key once');expect(text).not.toContain('Open Safe settings');
 expect(text).toContain('Setup stopped before finishing. Check the current status before continuing.');expect(text).not.toContain('get_credential_quote');expect(text).not.toContain('acquire_credential');expect(text).not.toContain('catalog unavailable');
 expect(state.preparationError).toBe(preparationError);expect(state.checkRequestStatus).not.toHaveBeenCalled();
});

it('retains a relevant deployed-Safe save failure as well as the current proposer failure',async()=>{
 const state=live();state.preparationError=PREPARATION_COPY.save_safe;state.runError='Proposer request is unconfirmed. Check its status.';
 await act(async()=>{view=create(<SetupProposer context={context} live={state}/>);});
 const text=JSON.stringify(view!.toJSON());expect(text).toContain('Your deployed wallet could not be saved to Orbit.');expect(text).toContain('Setup stopped before finishing.');expect(text).toContain('Safe’s service is busy right now.');
});

// Safe's transaction service rate-limited (429), over quota, unreachable or erroring. The stage arrives as could_not_observe
// with a typed code; the screen shows Product's headline and one sentence, owner export as the only primary action,
// "Try the service again" as the secondary one, and the service's own wording nowhere on screen.
const RATE_LIMIT_WHY='Safe’s service is rate limited; registration or proposal status is unknown. Honor retry/backoff. If using anonymous access, create a free Safe API key at https://developer.safe.global/api-keys and enter it privately in Settings → Safe API key, then recheck the proposer path. Never paste the key in chat or repeat a registration, signature or proposal merely because this check failed. Owner export remains optional.';
const QUOTA_WHY='Safe’s monthly API quota is exhausted. If using anonymous access, create a free Safe API key at https://developer.safe.global/api-keys and enter it privately in Settings → Safe API key. Stop repeated requests.';
const outsideDetails=(node:{type:unknown;children:unknown[]}):string=>node.type==='details'?'':node.children.map(c=>typeof c==='string'?c:outsideDetails(c as {type:unknown;children:unknown[]})).join(' ');
it.each([['rate limited','rate_limited',RATE_LIMIT_WHY,'API key at https://developer.safe.global'],['over quota','monthly_quota',QUOTA_WHY,'API key at https://developer.safe.global'],['timed out','unreachable','could not reach the tx-service: request timed out after 30s (connect error)','request timed out'],['erroring','service_error','the tx-service answered HTTP 503 when asked for the delegate list: <html>bad gateway</html>','bad gateway']] as const)('a Safe service that is %s shows owner export as the primary action, one sentence, and the raw reason only behind Technical details',async(_kind,code,why,raw)=>{
 const state=live();state.rail={...state.rail!,stages:[{id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'could_not_observe',why,actor:'curator',code}}]};
 const selectTransport=vi.fn().mockResolvedValue(undefined),transport={selectTransport} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupProposer context={context} live={state} transport={transport}/>);});
 const text=JSON.stringify(view!.toJSON());
 const busy=code==='rate_limited'||code==='monthly_quota';
 expect(text).toContain(busy?'Safe’s service is busy right now.':'Safe’s service did not answer.');
 expect(text).toContain('Your setup can continue without it. Export the setup batch and approve it in your Safe app; nothing is sent twice.');
 if(busy){expect(text).toContain('Safe’s service allows more requests with a free API key. Get one at ');expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Add a Safe API key')).toBe(true);}
 else{expect(text).not.toContain('free API key');expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Add a Safe API key')).toBe(false);}
 expect(view!.root.findByProps({'data-stop':'proposer'}).props['data-service-down']).toBe(true);
 // Exactly one primary, owner export; no address rows, no Safe-settings link, no red box, no owner blame.
 const primaries=view!.root.findAllByType('button').filter(b=>b.props.className==='wz-primary');
 expect(primaries.map(b=>b.children.join(''))).toEqual(['Use owner export']);
 expect(view!.root.findAllByType('a').map(a=>a.props.href)).toEqual(busy?['https://developer.safe.global/api-keys']:[]);
 for(const gone of ['Review Safe settings','Check proposer status','Proposer address','"warn"','Could not verify who controls your wallet','Do not repeat registration','Registration details','Use owner export instead'])expect(text).not.toContain(gone);
 // The raw reason appears once, inside the disclosure, never in the open text.
 expect(text).not.toContain(raw);
 expect(text).not.toContain('Technical details');
 const open=outsideDetails(view!.root as unknown as {type:unknown;children:unknown[]});
 expect(open).toContain('Your setup can continue');
 for(const leak of [raw,'rate limited','HTTP 503','tx-service','API key at'])expect(open).not.toContain(leak);
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Try the service again'))!.props.onClick());
 expect(state.checkRequestStatus).toHaveBeenCalledOnce();expect(selectTransport).not.toHaveBeenCalled();
 await act(async()=>primaries[0].props.onClick());
 expect(selectTransport).toHaveBeenCalledExactlyOnceWith(context,'owner_export');
});
it('without the export transport, the service screen keeps one primary (Resume) and says the export follows',async()=>{
 const state=live();state.run=vi.fn().mockResolvedValue(undefined);
 state.rail={...state.rail!,current_stage_id:'proposer_set',setupScope:{chain:'base',chain_id:8453,safe:null,address:'0x'+'4'.repeat(40),module:'0x'+'5'.repeat(40),source_safe:null,source_address:null,source_chain_id:null},stages:[
  {id:'safe_deployed',label:'Safe',authority:'auto',status:{kind:'done'}},{id:'module_deployed',label:'Module',authority:'auto',status:{kind:'done'}},
  {id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'could_not_observe',why:RATE_LIMIT_WHY,actor:'curator',code:'rate_limited'}}]};
 state.readiness={handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:1}} as never;
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={state}/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Resume setup, then export the setup batch');expect(text).not.toContain('Export the setup batch and approve it');
 expect(view!.root.findAllByType('button').filter(b=>b.props.className==='wz-primary').map(b=>b.children.join(''))).toEqual(['Resume setup']);
});
it.each([['an Orbit-side gap','Proposer was never evaluated','kit',undefined],['an unclassified curator reason','no tx-service slug has been measured for chain 999','curator',undefined]] as const)('%s on the proposer stage is not the service screen',async(_what,why,actor,code)=>{
 const state=live();state.rail={...state.rail!,stages:[{id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'could_not_observe',why,actor,...(code?{code}:{})}}]};
 const transport={selectTransport:vi.fn()} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupProposer context={context} live={state} transport={transport}/>);});
 const text=JSON.stringify(view!.toJSON());
 // No manual "Check proposer status"; the rail re-reads by itself. Owner export stays the way out.
 expect(text).not.toContain('busy right now');expect(text).not.toContain('did not answer');expect(text).not.toContain('Check proposer status');expect(text).toContain('Approve with a file instead');
 expect(view!.root.findAllByType('button').filter(b=>b.props.className==='wz-primary')).toHaveLength(0);
});

it('owners that could not be read offer one way out: Check again, which only reads',async()=>{
 const state=live();state.readiness={handoff:null} as unknown as LiveSetupContext['readiness'];(state as {status:unknown}).status={};
 state.rail={...state.rail!,stages:[{id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'could_not_observe',why:'Proposer was never evaluated',actor:'kit'}}]};
 const run=vi.fn();(state as {run:unknown}).run=run;
 const selectTransport=vi.fn(),transport={selectTransport} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupProposer context={context} live={state} transport={transport}/>);});
 expect(JSON.stringify(view!.toJSON())).toContain('Could not verify who controls your wallet');
 const buttons=view!.root.findAllByType('button').filter(b=>b.props.className==='wz-primary');
 expect(buttons.map(b=>b.children.join(''))).toEqual(['Check again']);
 await act(async()=>buttons[0]!.props.onClick());
 expect(state.checkRequestStatus).toHaveBeenCalledTimes(1);expect(run).not.toHaveBeenCalled();expect(selectTransport).not.toHaveBeenCalled();
});

// The set-proposer path stops the run instead of marking the stage. The report's typed stop code puts the same calm card up,
// without the run's own sentence; the stage may still read pending.
it('a run stopped by a busy Safe service lands on the calm card with owner export as the one primary',async()=>{
 const state=live();state.run=vi.fn().mockResolvedValue(undefined);state.canRun=true;
 state.rail={...state.rail!,current_stage_id:'proposer_set',setupScope:{chain:'base',chain_id:8453,safe:'base-safe',address:context.destination!.address,module:'0x'+'5'.repeat(40),source_safe:null,source_address:null,source_chain_id:null},stages:[
  {id:'safe_deployed',label:'Safe',authority:'auto',status:{kind:'done'}},{id:'module_deployed',label:'Module',authority:'auto',status:{kind:'done'}},
  {id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'pending'}}]};
 state.readiness={safe_address:context.destination!.address,handoff:{state:'confirmed',operator_is_owner:true,human_owner_count:0}} as never;
 state.runFault='rate_limited';
 const selectTransport=vi.fn().mockResolvedValue(undefined),transport={selectTransport} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupProposer context={context} live={state} transport={transport}/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Safe’s service is busy right now.');expect(text).not.toContain('Register your agent as proposer');expect(text).not.toContain('Continue setup');
 expect(view!.root.findByProps({'data-stop':'proposer'}).props['data-service-down']).toBe(true);
 expect(view!.root.findAllByType('button').filter(b=>b.props.className==='wz-primary').map(b=>b.children.join(''))).toEqual(['Use owner export']);
 expect(state.run).not.toHaveBeenCalled();
});
it('the inline key field saves through the settings API, re-runs the check, and never echoes the key',async()=>{
 const state=live();state.rail={...state.rail!,stages:[{id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'could_not_observe',why:RATE_LIMIT_WHY,actor:'curator',code:'rate_limited'}}]};
 vi.mocked(saveSafeServiceSettings).mockResolvedValue({...keySettings,configured:true,revision:'rev-2'});
 const transport={selectTransport:vi.fn()} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupProposer context={context} live={state} transport={transport}/>);});
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Add a Safe API key')!.props.onClick());
 const input=view!.root.findByType('input');expect(input.props.type).toBe('password');expect(input.props.autoComplete).toBe('off');
 const save=()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Save key')!;
 expect(save().props.disabled).toBe(true);
 await act(async()=>input.props.onChange({target:{value:'DISPOSABLE-KEY-VALUE'}}));
 expect(save().props.disabled).toBe(false);
 await act(async()=>save().props.onClick());
 expect(saveSafeServiceSettings).toHaveBeenCalledExactlyOnceWith({action:'set',revision:'rev-1',origin:'https://api.safe.global',api_key:'DISPOSABLE-KEY-VALUE'});
 expect(state.checkRequestStatus).toHaveBeenCalledOnce();
 expect(JSON.stringify(view!.toJSON())).not.toContain('DISPOSABLE-KEY-VALUE');
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 // The card says the key is saved while the check re-runs, and the ghost offers to replace it.
 expect(JSON.stringify(view!.toJSON())).toContain('The key is saved. Safe’s service is still busy; owner export continues without it.');
 expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Replace Safe API key')).toBe(true);
 expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Add a Safe API key')).toBe(false);
 // A host-managed key: no offer at all, one sentence instead.
 vi.mocked(getSafeServiceSettings).mockResolvedValueOnce({...keySettings,source:'environment',editable:false});
 await act(async()=>{view!.update(<SetupProposer context={{...context,chain:'mainnet',chainId:1}} live={state} transport={transport}/>);});
 expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Add a Safe API key')).toBe(false);
 expect(JSON.stringify(view!.toJSON())).toContain('Your host manages the Safe API key.');
});

// Under a stop card the proposer screen offers no second button for the same action; the card's Try again is the one way on.
it('hides its own Continue setup while a stop card is shown',async()=>{
 const safe='0x'+'2'.repeat(40),module='0x'+'4'.repeat(40);
 const base={rail:{operator:'0x'+'3'.repeat(40),safe,current_stage_id:'proposer_set',setupScope:{chain:'base',chain_id:8453,address:safe,module},stages:[{id:'safe_deployed',status:{kind:'done'},authority:'auto'},{id:'module_deployed',status:{kind:'done'},authority:'auto'},{id:'proposer_set',status:{kind:'pending'},authority:'auto'}]},readiness:{safe_address:safe},status:{},running:false,awaitingConfirmation:false,canRun:true,runError:null,run:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn()} as unknown as LiveSetupContext;
 const labels=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
 await act(async()=>{view=create(<SetupProposer context={context} live={base}/>);});
 expect(labels()).toContain('Continue setup');
 await act(async()=>{view!.update(<SetupProposer context={context} live={{...base,stopped:true}}/>);});
 expect(labels()).not.toContain('Continue setup');
});

// #252: the last run stopped after the wallet step (receipt predicted = actual, module not done). Continue setup runs the
// same setup once; the wallet is known, so the owner-check heading never shows. Uncertain evidence keeps it hidden.
// The rail shows the module step as skipped there, so canRun is false; only canContinueModule enables the button.
it.each(['stopped','module-unknown','receipt-mismatch','not-stopped','unconfirmed','no-gate'] as const)('offers Continue setup after a stop past the wallet step only on evidence: %s',async variant=>{
 const addr='0x'+'4'.repeat(40);
 let finish!:()=>void;const state=live();state.run=vi.fn(()=>new Promise<void>(r=>{finish=r;}));state.canRun=false;state.canContinueModule=variant!=='no-gate';state.awaitingConfirmation=variant==='unconfirmed';
 state.rail={...state.rail!,current_stage_id:'module_deployed',safe:null,setupScope:{chain:'base',chain_id:8453,safe:'base-safe',address:addr,module:null,source_safe:null,source_address:null,source_chain_id:null},stages:[
  {id:'safe_deployed',label:'Safe',authority:'auto',status:{kind:'done'}},
  {id:'module_deployed',label:'Module',authority:'auto',status:{kind:'skipped',why:'It is created in the setup you approve.'}},
  {id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'waiting',actor:'user',on:'The new owner must add the agent as proposer.'}}]} as never;
 state.readiness={handoff:{state:'confirmed',operator_is_owner:null,human_owner_count:null}} as never;
 state.status={quick_setup:{base:{chain:'base',reached:'safe_deployed',stopped_because:variant==='not-stopped'?undefined:'module_deployed is not done: no receipt, and nothing on chain',
  next:{kind:'run',state:'module_deployed',actor:'you',next_action:'run'},steps:[
  {state:'safe_deployed',irreversible:true,verdict:'done',receipt:{chain:'base',state:'safe_deployed',predicted:addr,actual:variant==='receipt-mismatch'?'0x'+'7'.repeat(40):addr.toUpperCase().replace('0X','0x')}},
  {state:'module_deployed',irreversible:true,verdict:variant==='module-unknown'?'unknown':'not_done',detail:'no receipt, and nothing on chain'}]}}} as never;
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={state}/>);});
 const text=JSON.stringify(view!.toJSON()),button=view!.root.findAllByType('button').find(b=>b.children.includes('Continue setup'));
 if(variant!=='stopped'){expect(button?.props.disabled??true).toBe(true);if(variant!=='unconfirmed'&&variant!=='no-gate')expect(text).not.toContain('The next step needs your go-ahead');return;}
 expect(text).not.toContain('Could not verify who controls your wallet');
 expect(text).toContain('The next step needs your go-ahead. Continue setup when you’re ready.');
 // A second press while the run is in flight sends nothing more.
 await act(async()=>{button!.props.onClick();button!.props.onClick();});
 expect(state.run).toHaveBeenCalledOnce();await act(async()=>finish());
});

// The wallet is created but not saved, its module comes with the owner's approval (skipped, no address), and Safe's
// service doesn't answer: Resume setup is the one way on, and it starts the run.
const unsaved=(over:{address?:string|null;code?:string;stage?:object;runFault?:string|null;safe?:string}={})=>{
 const state=live();state.run=vi.fn().mockResolvedValue(undefined);state.canRun=false;state.runFault=(over.runFault??null) as never;
 state.rail={...state.rail!,current_stage_id:'proposer_set',safe:null,setupScope:{chain:'base',chain_id:8453,safe:null,address:over.address===undefined?'0x'+'4'.repeat(40):over.address,module:null,source_safe:null,source_address:null,source_chain_id:null},stages:[
  {id:'safe_deployed',label:'Safe',authority:'auto',status:{kind:'done'}},
  {id:'module_deployed',label:'Module',authority:'auto',status:{kind:'skipped',why:'It is created in the setup you approve.'}},
  {id:'proposer_set',label:'Register proposer',authority:'auto',status:over.stage??{kind:'could_not_observe',why:'no answer',actor:'curator',code:over.code??'unreachable'}}]} as never;
 state.readiness=(over.safe?{safe_address:over.safe}:{}) as never;state.status={} as never;
 return state;
};
const names=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
const offered={selectTransport:vi.fn()} as unknown as ScopedSetupTransport;
it.each(['unreachable','service_error','rate_limited','monthly_quota'])('a created wallet that isn’t saved yet can resume while Safe’s service gives no answer (%s)',async code=>{
 const state=unsaved({code});
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={state} transport={offered}/>);});
 expect(names()).toContain('Resume setup');expect(names()).not.toContain('Use owner export');
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Your wallet is created. Resume to finish saving this setup; it will not be created again.');
 expect(text).not.toContain('module');
 expect(state.run).not.toHaveBeenCalled();
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Resume setup'))!.props.onClick());
 expect(state.run).toHaveBeenCalledOnce();
});
it('the same after a run that Safe’s service stopped',async()=>{
 const state=unsaved({stage:{kind:'pending'},runFault:'unreachable'});
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={state} transport={offered}/>);});
 expect(names()).toContain('Resume setup');
});
it('the same once the service answers and the step is Orbit’s own to run',async()=>{
 const state=unsaved({stage:{kind:'pending'}});
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={state} transport={offered}/>);});
 expect(names()).toContain('Resume setup');expect(state.run).not.toHaveBeenCalled();
});
it.each(['awaitingConfirmation','running'] as const)('Resume setup for an unsaved wallet waits while %s',async flag=>{
 const state=unsaved();state[flag]=true as never;
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={state} transport={offered}/>);});
 const b=view!.root.findAllByType('button').find(x=>/^Resum/.test(x.children.join('')))!;
 expect(b.props.disabled).toBe(true);await act(async()=>{b.props.onClick();});expect(state.run).not.toHaveBeenCalled();
});
it.each([['no wallet address',{address:null}],['a wallet already saved',{safe:'0x'+'4'.repeat(40)}],['a service that answers',{stage:{kind:'waiting',actor:'user',on:'Add the proposer.'}}]] as const)('no Resume setup with %s',async(_,over)=>{
 await act(async()=>{view=create(<SetupProposer context={{chain:'base',chainId:8453}} live={unsaved(over as never)} transport={offered}/>);});
 expect(names()).not.toContain('Resume setup');
});
