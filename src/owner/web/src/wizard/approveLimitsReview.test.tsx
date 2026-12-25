// The limits on Approve never strand the owner, say plainly when their scope changed or couldn't be read (the raw reason
// never on the main view), and the plain summary names gas in the network's own unit.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,onTestFinished,vi} from 'vitest';
import {SetupReview,SetupAllows,LIMITS_RETRY_MS} from './SetupReview';
import {getPending,getProposal,type Proposal} from '../api';
import type {LiveSetupContext,ScopedSetupTransport,SetupEffectReview} from './setupIntegration';
const wallet=vi.hoisted(()=>({connected:false}));
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:wallet.connected}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
const connectModal=vi.hoisted(()=>({open:vi.fn()}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:connectModal.open})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(),consoleCallRaw:vi.fn(),getPending:vi.fn(),getProposal:vi.fn()}));

const address='0x'+'2'.repeat(40);
const destination={safe:'base-safe',chain:'base',chainId:8453,address};
let view:ReactTestRenderer|undefined;
beforeEach(()=>{
 const m=new Map<string,string>();
 const store={getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>{m.set(k,v);},removeItem:(k:string)=>{m.delete(k);}};
 vi.stubGlobal('sessionStorage',store);vi.stubGlobal('localStorage',store);
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();vi.useRealTimers();});

const pending={proposals:[{id:'p1',machine:'*global*',status:'pending',origin:'owner_console'}]};
const proposal=(extra:Partial<Proposal>={})=>({id:'p1',rows:[{label:'Per-action cap',value:'$500.00'}],scope_matches:true,message_to_sign:'m',...extra}) as unknown as Proposal;
async function approve(more:Partial<LiveSetupContext>={}){
 // A reviewed update already waits (owner_batch_ready), so nothing is prepared and the limits section is in view.
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:false,packages_ready:true,owner_batch_ready:true,
  mandate:{required:true,drafted:true,pending_proposal:true,answers_needed:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn(),...more} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 await flush();
}
const flush=()=>act(async()=>{for(let i=0;i<6;i++)await Promise.resolve();});
const text=()=>JSON.stringify(view!.toJSON());
// The rendered words, joined the way a reader sees them (JSX splits adjacent expressions into separate children).
const words=():string=>{const walk=(n:unknown):string=>typeof n==='string'?n:Array.isArray(n)?n.map(walk).join(''):n&&typeof n==='object'?walk((n as {children?:unknown}).children??[]):'';return walk(view!.toJSON());};
const buttons=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));

it('a failed limits read says so, offers Try again, and reads again by itself (S4)',async()=>{
 vi.useFakeTimers({shouldAdvanceTime:false});
 vi.mocked(getPending).mockRejectedValueOnce(new Error('connection reset')).mockResolvedValue(pending as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal()} as never);
 await approve();
 expect(text()).toContain('Orbit couldn’t read your limits just now.');
 expect(buttons()).toContain('Try again');
 await act(async()=>{await vi.advanceTimersByTimeAsync(LIMITS_RETRY_MS[0]);});
 await flush();
 expect(text()).toContain('Per-action cap');
 expect(text()).not.toContain('couldn’t read your limits');
});

it('Try again reads the limits again at once (S4)',async()=>{
 vi.useFakeTimers({shouldAdvanceTime:false});
 vi.mocked(getPending).mockRejectedValueOnce(new Error('connection reset')).mockResolvedValue(pending as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal()} as never);
 await approve();
 const again=view!.root.findAllByType('button').find(b=>b.children.join('')==='Try again')!;
 await act(async()=>{again.props.onClick();});
 await flush();
 expect(text()).toContain('Per-action cap');
});

it('limits for a changed set of wallets say so plainly and are not signable (S5)',async()=>{
 vi.mocked(getPending).mockResolvedValue(pending as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal({scope_matches:false})} as never);
 await approve();
 expect(text()).toContain('These limits are for a different set of wallets.');
 expect(text()).not.toContain('Per-action cap');
 expect(buttons()).toContain('Try again');
 expect(buttons()).not.toContain('Approve with your wallet');
});

it('limits Orbit could not render show a plain sentence, never the raw reason (S3)',async()=>{
 vi.mocked(getPending).mockResolvedValue(pending as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal({rows:[],rows_error:'mandate_rows: unexpected key `caps.x` at line 3'} as never)} as never);
 await approve();
 expect(text()).toContain('Orbit couldn’t read these limits just now.');
 expect(text()).not.toContain('mandate_rows');
});

const gasReview=(amount:string)=>({packages:[{id:'dialectic/gas-top-up',name:'Gas Top Up',version:'1'}],calls:[],operator:'0x'+'4'.repeat(40),guardian:null,
 permissions:[{position_id:'1',description:'',instruction_key:'gas-top-up',source:'package:dialectic/gas-top-up',vars:{amount,to:'${config.operator_address}'}}]}) as unknown as SetupEffectReview;

it('names gas in the network’s own unit, and invents none (S1)',async()=>{
 await act(async()=>{view=create(<SetupAllows review={gasReview('10000000000000000')} tokens={null} chain="hyperevm" unit="HYPE"/>);});
 expect(words()).toContain('0.01 HYPE each to');
 expect(words()).not.toContain('ETH');
 await act(async()=>{view!.update(<SetupAllows review={gasReview('10000000000000000')} tokens={null} chain="hyperevm" unit={null}/>);});
 expect(words()).toContain('0.01 each to');
 expect(words()).not.toContain('ETH');
});

// Under signed limits, Orbit prepares a new wallet's setup only once the limits name it (limits_cover_new_safe_first).
// The order: sign the limits, then Orbit prepares, then confirm.
vi.mock('../components/SignCeremony',async o=>({...await o<typeof import('../components/SignCeremony')>(),signAndApproveMandate:vi.fn(async()=>({status:'active'})),mandateActive:(r:{status?:string})=>r?.status==='active'}));
async function addingFirstTime(extraLive:Record<string,unknown>={},pendingList:unknown=pending,prop:Proposal=proposal()){
 const {consoleCallRaw}=await import('../api');
 vi.mocked(consoleCallRaw).mockRejectedValue(Object.assign(new Error('Sign the limits first.'),{body:{data:{code:'limits_cover_new_safe_first',retry:false}}}));
 vi.mocked(getPending).mockResolvedValue(pendingList as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:prop} as never);
 const live={readiness:{chain:'hyperevm',machine:'hyper-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:true,owner_batch_ready:false,
  mandate:{required:true,drafted:true,pending_proposal:true,answers_needed:false,uncovered:true},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn(),...extraLive} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 const dest={safe:'hyper-safe',chain:'hyperevm',chainId:999,address};
 await act(async()=>{view=create(<SetupReview context={{chain:'hyperevm',chainId:999,destination:dest,source:{safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)}}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 for(let i=0;i<4;i++)await flush();
 return consoleCallRaw;
}
it('signs the limits first when Orbit asks, then prepares the setup',async()=>{
 wallet.connected=true;onTestFinished(()=>{wallet.connected=false;});
 localStorage.setItem('orbit:setup-limits-carried','p1');
 const raw=await addingFirstTime();
 expect(words()).toContain('Sign your limits first.');
 expect(words()).toContain('Your limits stay the same. You sign them again so they also cover HyperEVM.');
 expect(text()).not.toContain('couldn’t be prepared');
 const before=vi.mocked(raw).mock.calls.length;
 const sign=view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve with your wallet')!;
 await act(async()=>{await sign.props.onClick();});
 for(let i=0;i<4;i++)await flush();
 expect(vi.mocked(raw).mock.calls.length).toBeGreaterThan(before);
});
// Only the carried-over draft is called "the same"; any other pending limits show as they are.
it('never calls a different pending draft "the same limits"',async()=>{
 localStorage.setItem('orbit:setup-limits-carried','other-id');
 await addingFirstTime();
 expect(words()).not.toContain('Your limits stay the same');
});
// A limits signature that didn't go through never goes on to prepare the setup.
it('a failed limits signature never prepares the setup',async()=>{
 localStorage.setItem('orbit:setup-limits-carried','p1');
 const {signAndApproveMandate}=await import('../components/SignCeremony');
 vi.mocked(signAndApproveMandate).mockResolvedValueOnce({status:'pending',error:'owner_signature_invalid'} as never);
 const raw=await addingFirstTime();
 const before=vi.mocked(raw).mock.calls.length;
 const sign=view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve with your wallet')!;
 await act(async()=>{await sign.props.onClick();});
 for(let i=0;i<4;i++)await flush();
 expect(vi.mocked(raw).mock.calls.length).toBe(before);
 expect(words()).toContain('Sign your limits first.');
});

// Check again on "Sign your limits first." asks Orbit for the carry-over again, from the start.
it('Check again asks Orbit for the carried-over limits again',async()=>{
 const retryCarryOver=vi.fn();
 await addingFirstTime({retryCarryOver},{proposals:[]});
 const again=view!.root.findAllByType('button').find(b=>b.children.join('')==='Check again')!;
 await act(async()=>{again.props.onClick();});
 expect(retryCarryOver).toHaveBeenCalledOnce();
});
// Other limits waiting that don't include the new wallet get one plain sentence, not a loop.
it('says plainly when other waiting limits don’t include the new wallet',async()=>{
 await addingFirstTime({},pending,proposal({scope_matches:false}));
 expect(words()).toContain('Other limits are waiting to be signed and don’t include this wallet yet. Sign or decline them in Settings first, then check again.');
 expect(words()).not.toContain('These limits are for a different set of wallets');
});

// With limits owed, Orbit is asked first whether the plan and the limits go in one signature.
const oneQuestion={status:'needs_owner_signature',changed:false,message_to_sign:'Orbit setup approval: spending plan and limits\nCheck code: 0xabc/1',limits_change:'Limits v1: your first limits, as shown to you, counted in US dollars',limits_currency:'usd-reference',
 mandate:[{label:'Per-action cap',value:'$500.00'}],currency_by_safe:[],who_signs:'One wallet signs.',
 check_code_parts:{plan_digest:'0x'+'d'.repeat(64),plan_expires_at:4102444800,proposal_id:'p1',mandate_keccak:'0x'+'e'.repeat(64),check_code:'0xabc',safes:[{network:'base',chain_id:8453,address,not_created_yet:false}]},
 plan:{digest:'0x'+'d'.repeat(64),status:'awaiting_approval',approved:false,expires_at:4102444800,note:'',networks:[]},proposal_id:'p1',limits_version:1,confirm:'ref-1',expires_at:4102444800,valid_for_s:900};
it('shows the one approval screen first when Orbit can take both in one signature, then continues',async()=>{
 wallet.connected=true;onTestFinished(()=>{wallet.connected=false;});
 vi.mocked(getPending).mockResolvedValue(pending as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal()} as never);
 const f=vi.fn(async(u:string)=>new Response(JSON.stringify(u.endsWith('/question')?oneQuestion:{status:'approved',owner_sentence:'Your spending plan is approved and your limits are active.',signed_by:address,limits:{},plan:{},next:''})));
 vi.stubGlobal('fetch',f);
 await approve();await flush();
 expect(words()).toContain('Approve your setup');
 expect(words()).toContain('Per-action cap');
 expect(buttons()).toContain('Sign and approve');
 expect(buttons()).not.toContain('Approve with your wallet');
 const go=view!.root.findAllByType('button').find(b=>b.children.join('')==='Sign and approve')!;
 await act(async()=>{go.props.onClick();});await flush();await flush();
 expect(f.mock.calls.some(([u])=>u==='/api/onboarding/setup-approval/approve')).toBe(true);
 expect(buttons()).not.toContain('Sign and approve');
 expect(words()).not.toContain('Approve your setupOne signature');
});
it('falls back to today’s limits step when Orbit says two signatures',async()=>{
 vi.mocked(getPending).mockResolvedValue(pending as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal()} as never);
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({error:'Two.',code:'combined_not_available',two_signatures:true}),{status:409})));
 await approve();await flush();
 expect(buttons()).not.toContain('Sign and approve');
 expect(text()).toContain('Per-action cap');
});
it('limits active but the plan not approved: says so, and setup carries on without asking for the limits again',async()=>{
 wallet.connected=true;onTestFinished(()=>{wallet.connected=false;});
 vi.mocked(getPending).mockResolvedValue(pending as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal()} as never);
 const SENT='Your limits are active. The spending plan wasn’t approved: it ran out of time. Sign the spending plan on its own to continue.';
 vi.stubGlobal('fetch',vi.fn(async(u:string)=>new Response(JSON.stringify(u.endsWith('/question')?oneQuestion:{status:'limits_active_plan_not_approved',owner_sentence:SENT,signed_by:address,limits:{},next:{tool:'present_funding_plan_for_signing',args:{}}}))));
 await approve();await flush();
 const go=view!.root.findAllByType('button').find(b=>b.children.join('')==='Sign and approve')!;
 await act(async()=>{go.props.onClick();});await flush();await flush();
 expect(buttons()).not.toContain('Sign and approve');
 expect(buttons()).not.toContain('Sign your limits');
 expect(text()).not.toContain('Per-action cap');
 // Orbit's sentence stays on screen, so the owner knows the plan is next.
 expect(text()).toContain(SENT);
});

// Approve shows the prepared packages with one quiet Change, which opens the package screens.
it('offers Change beside what the setup allows, only when it can be changed here',async()=>{
 const onChange=vi.fn();
 await act(async()=>{view=create(<SetupAllows review={gasReview('10000000000000000')} tokens={null} chain="base" unit="ETH" onChange={onChange}/>);});
 const change=view!.root.findAllByType('button').find(b=>[b.props.children].flat().join('')==='Change')!;
 await act(async()=>{change.props.onClick();});
 expect(onChange).toHaveBeenCalledOnce();
 await act(async()=>{view!.update(<SetupAllows review={gasReview('10000000000000000')} tokens={null} chain="base" unit="ETH"/>);});
 expect(view!.root.findAllByType('button').some(b=>[b.props.children].flat().join('')==='Change')).toBe(false);
});

// Limits waiting while the setup can't be prepared are signed here, on Approve, never in the console.
it('signs the limits in place when the setup can’t be prepared yet (D4)',async()=>{
 vi.mocked(getPending).mockResolvedValue(pending as never);vi.mocked(getProposal).mockResolvedValue({proposal:proposal()} as never);
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:false,composition_available:false,packages_ready:true,
  mandate:{required:true,drafted:true,pending_proposal:true,answers_needed:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  limitsFirst:true,canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 await flush();
 expect(words()).toContain('Sign your limits first.');
 expect(buttons()).toContain('Approve with your wallet');
});

// After the limits were signed, generation was refused because the packages weren't installed yet: it's a wait, not
// "Your setup couldn't be prepared". Orbit installs, the page asks again.
it('waits for the packages to install instead of failing, and prepares once they are (N1)',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout']});
 const {consoleCallRaw}=await import('../api');
 let installed=false;
 vi.mocked(consoleCallRaw).mockImplementation((async()=>{if(!installed)throw Object.assign(new Error('Selected packages are not installed'),{status:400,data:{code:'packages_installing',retry:true}});return {text:'{}',body:{}};}) as never);
 const runAuto=vi.fn(async()=>{});
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:false,
  mandate:{required:true,drafted:true,pending_proposal:false,answers_needed:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto,recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 await flush();
 expect(words()).not.toContain('couldn’t be prepared');
 expect(runAuto).toHaveBeenCalledOnce();
 const before=vi.mocked(consoleCallRaw).mock.calls.length;
 await act(async()=>{await vi.advanceTimersByTimeAsync(4000);});await flush();
 expect(vi.mocked(consoleCallRaw).mock.calls.length).toBeGreaterThan(before);
 expect(words()).not.toContain('couldn’t be prepared');
});

// The limits on Approve don't show every technical row (schema, objection window, review mode, exit_only…).
// The main caps show; the rest is under All settings.
it('shows the main caps up front and the rest under All settings',async()=>{
 const {YourLimits}=await import('./SetupReview');
 const rows=[{label:'Schema',value:'G1 — caps measured against GLOBAL NAV, not one safe’s'},{label:'Per-transaction cap',value:'100.00'},{label:'Daily deployment (whole portfolio)',value:'250.00'},
  {label:'Max position concentration',value:'20% of GLOBAL NAV'},{label:'Max protocol concentration',value:'30% of GLOBAL NAV'},{label:'Perpetuals (HyperCore) · Max perp leverage',value:'1.00×'},
  {label:'Objection window',value:'7200s'},{label:'Review mode',value:'explicit_approval'}];
 await act(async()=>{view=create(<YourLimits proposal={proposal({rows}) as never} onRetry={vi.fn()}/>);});
 const up=view!.root.findAll(n=>n.type==='dl')[0];
 const shown=up.findAll(n=>n.type==='dt').map(n=>[n.props.children].flat().join(''));
 expect(shown).toEqual(['Per-transaction cap','Daily deployment (whole portfolio)','Max position concentration','Max protocol concentration','Perpetuals (HyperCore) · Max perp leverage']);
 expect(words()).toContain('All settings');
});

// After a reload the review shows no heading until it knows the transaction.
it('stays quiet until the recovery read lands when asked to',async()=>{
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:false,packages_ready:true,owner_batch_ready:false},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(()=>new Promise(()=>{}))} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()} quietUntilKnown/>);});
 await flush();
 expect(view!.root.findAll(n=>n.props.className==='wz-h')).toHaveLength(0);
 expect(words()).toContain('Checking your setup…');
});

// The one waiting draft Orbit names (limits_proposal_id) is the one signed, even from the agent; a
// single agent draft is never called "more than one".
it('signs the draft Orbit names, and never calls one draft ambiguous (D21)',async()=>{
 vi.mocked(getPending).mockResolvedValue({proposals:[{id:'gp_1',machine:'*global*',status:'pending',origin:'agent_mcp'}]} as never);
 vi.mocked(getProposal).mockResolvedValue({proposal:proposal({id:'gp_1'})} as never);
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:false,packages_ready:true,owner_batch_ready:true,limits_proposal_id:'gp_1',
  mandate:{required:true,drafted:true,pending_proposal:true,answers_needed:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 await flush();
 expect(words()).not.toContain('More than one set of limits');
 expect(words()).toContain('Per-action cap');
});

// Packages_not_installed (no run live) starts the setup run, which installs; then preparing asks again.
it('starts the setup run on packages_not_installed instead of looping (M-5)',async()=>{
 const {consoleCallRaw}=await import('../api');
 vi.mocked(consoleCallRaw).mockImplementation((async()=>{throw Object.assign(new Error('Orbit installs your packages when setup continues. Nothing was sent.'),{status:400,data:{code:'packages_not_installed',retry:false}});}) as never);
 const runAuto=vi.fn(async()=>{});
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:true,
  mandate:{required:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto,recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 await flush();
 expect(runAuto).toHaveBeenCalledOnce();
 expect(words()).not.toContain('couldn’t be prepared');
});
// An update already sent, downloaded or signed is never replaced; Orbit's words say what to do.
it('shows Orbit’s words when a sent update can’t be replaced (M-2)',async()=>{
 const {consoleCallRaw}=await import('../api');
 vi.mocked(consoleCallRaw).mockImplementation((async()=>{throw Object.assign(new Error('Your earlier update was already sent to your Safe app, so it was not replaced. Approve or reject it there first.'),{status:409,data:{code:'settings_changed_after_send',retry:false}});}) as never);
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:true,mandate:{required:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 await flush();
 expect(words()).toContain('Approve or reject it there first.');
 expect(buttons()).not.toContain('Try again');
});

// With no wallet connected (a pasted address, a new browser), Sign opens the connect window and says so,
// and nothing is signed.
it('asks to connect the wallet before signing the limits',async()=>{
 localStorage.setItem('orbit:setup-limits-carried','p1');
 const {signAndApproveMandate}=await import('../components/SignCeremony');
 const before=vi.mocked(signAndApproveMandate).mock.calls.length;
 await addingFirstTime();
 const sign=view!.root.findAll(n=>n.type==='button'&&/^Approve with your wallet$/.test(String(n.children.join?n.children.join(''):'')))[0];
 await act(async()=>{sign.props.onClick();});
 for(let i=0;i<3;i++)await flush();
 expect(connectModal.open).toHaveBeenCalled();
 expect(words()).toContain('Connect the wallet that owns your Orbit wallet');
 expect(vi.mocked(signAndApproveMandate).mock.calls.length).toBe(before);
});
