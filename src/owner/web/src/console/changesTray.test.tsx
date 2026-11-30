import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {consoleCall,getBillingRead,getProposal} from '../api';
import type {ChangePlan,PendingChanges} from '../contracts/v015';
import type {CheckoutDraft,CheckoutReview} from './PendingChangesPanel';
import {checkoutScope} from './checkoutHost';
import {currentStep,confirmedIds,fallbackPlan,packageRefusal,pendingFromDrafts,proposalOutcome,refusalSentence,safeTimeline,signatureSettledWords,startBlocked,stepWhat,trayPlan,traySummary,confirmFlag,draftItemLabel,positionValue,type TrayStep} from './changesModel';
import {ChangesChip,ChangesPage,HoldWarning,readTray,trayNavigation,TRAY_RECHECK_MS,type TrayRead} from './ChangesPage';
import type {SafeScope} from './ownerNavigation';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getProposal:vi.fn(async()=>{throw new Error('not in these tests');}),rejectProposal:vi.fn(),getBillingRead:vi.fn(async()=>{throw new Error('no billing in these tests');})}));
vi.mock('../components/SignCeremony',()=>({SignCeremony:()=><p>Sign ceremony</p>}));
vi.mock('../wizard/ProposerApprove',()=>({ProposerApprove:(p:{label:string})=><button type="button">{p.label}</button>}));

const address=(n:string)=>'0x'+n.repeat(40),hash=(n:string)=>'0x'+n.repeat(64);
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:address('1')};
const hyper:SafeScope={safe:'hyperevm-safe',chain:'hyperevm',chainId:999,address:address('2')};
const safes=[{name:base.safe,chain:'base',safe:base.address,module:address('3')},{name:hyper.safe,chain:'hyperevm',safe:hyper.address,module:address('4')}];
const sb=checkoutScope(base,safes[0].module);
const pending:PendingChanges={mandate:[{proposal_id:'prop-1',created_unix:1,expires_unix:2,origin:'agent_mcp',change_count:2}],
 checkouts:[{safe:base.safe,network:'base',chain_id:8453,revision:3,digest:hash('a'),items:[{item_id:'i-sub',kind:'subscription'},{item_id:'i-ctl',kind:'module_control'}],review_id:null,proposal_status:null},
  {safe:hyper.safe,network:'hyperevm',chain_id:999,revision:1,digest:hash('b'),items:[{item_id:'i-pkg',kind:'permission_root'}],review_id:null,proposal_status:null}],total:4};
const plan:ChangePlan={pending_total:4,steps:[
 // Mandate items carry the field path and the stored raw values; checkout items carry their kind.
 {id:'mandate:prop-1',kind:'signature',title:'Sign your agent’s new limits',after:[],reason_code:'mandate_proposal',state:'active',items:[{source:'mandate',item_id:'caps.per_tx',label:'caps.per_tx',before:'5000',after:'7500'}]},
 {id:'s2',kind:'safe_transaction',network:'base',safe:base.safe,title:'Approve in your Base Safe app',after:['mandate:prop-1'],reason_code:'subscription_needs_root',state:'pending',registration:'registered',items:[{source:'checkout',item_id:'i-sub',label:'subscription',before:null,after:null}]},
 {id:'s3',kind:'local',network:'base',safe:base.safe,title:'Finishing on Base',after:['s2'],reason_code:'finalize_checkout',state:'pending',items:[]},
 {id:'s4',kind:'wait',network:'base',safe:base.safe,title:'Activating your plan',after:['s3'],reason_code:'plan_activating',state:'pending',items:[]},
 {id:'s5',kind:'signature',network:'hyperevm',safe:hyper.safe,title:'Let Orbit send changes to your HyperEVM Safe app',after:[],reason_code:'proposer_registration',state:'active',items:[]},
 {id:'s6',kind:'safe_transaction',network:'hyperevm',safe:hyper.safe,title:'Approve in your HyperEVM Safe app',after:['s5'],reason_code:'checkout_draft',state:'pending',registration:'absent',items:[{source:'checkout',item_id:'i-pkg',label:'permission_root',before:null,after:null}]},
]};
const notFound=()=>Object.assign(new Error('unknown console action'),{status:404});
const words=(html:string)=>html.replace(/<[^>]+>/g,' ');
const OWNER_WORDS=/\b(co-?owners?|owners?)\b/i;

let storage:Map<string,string>,session:Map<string,string>,renderer:ReactTestRenderer|undefined;
const store=(m:Map<string,string>)=>({getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>m.set(k,v),removeItem:(k:string)=>m.delete(k)});
beforeEach(()=>{vi.clearAllMocks();storage=new Map();session=new Map();vi.stubGlobal('localStorage',store(storage));vi.stubGlobal('sessionStorage',store(session));vi.stubGlobal('fetch',vi.fn(()=>{throw new Error('Unexpected live HTTP');}));});
afterEach(async()=>{await act(async()=>{renderer?.unmount();});renderer=undefined;vi.unstubAllGlobals();});
async function flush(task:()=>void=()=>{}){await act(async()=>{task();for(let n=0;n<20;n++)await Promise.resolve();});}
const text=()=>JSON.stringify(renderer!.toJSON());
const page=(read:()=>Promise<TrayRead>,extra:Record<string,unknown>={})=><ChangesPage scopes={[base,hyper]} safes={safes} proposals={[]} navigate={vi.fn()} read={read} {...extra}/>;

describe('the order of the tray',()=>{
 it('follows B11 when it answers: local steps show as Orbit’s own, the registration is a one-time signature, the wait only where the plan says',()=>{
  const t=trayPlan(pending,plan);
  expect(t.source).toEqual({contents:'pending_changes',order:'change_plan'});
  expect(t.steps.map(s=>[s.id,s.kind])).toEqual([['mandate:prop-1','signature'],['s2','safe_transaction'],['s3','wait'],['s4','wait'],['s5','registration'],['s6','safe_transaction']]);
  // The page's own words: the rule's name and its values as Rules shows them; a checkout item's kind.
  expect(t.steps[0].items[0]).toMatchObject({label:'Most it can put in one action',before:'$5,000',after:'$7,500',proposalId:'prop-1'});
  expect(t.steps[1].items[0]).toMatchObject({before:null,after:null,label:'Let your wallet pay for your plan'});
  expect(t.steps[5].items[0].label).toBe('Package permissions');
  // The draft's own label wins when the tray has it.
  expect(trayPlan(pending,plan,{'i-pkg':'Token transfers'}).steps[5].items[0].label).toBe('Token transfers');
  expect(stepWhat(t.steps[2])).toBe('Orbit finishes this by itself. There’s nothing for you to do.');
 });
 it('falls back to a fixed honest order without B11: the signature first, one Safe transaction per network, no wait or registration step',()=>{
  const t=trayPlan(pending,null);
  expect(t.source.order).toBe('fixed');
  expect(t.steps.map(s=>[s.kind,s.network])).toEqual([['signature',null],['safe_transaction','base'],['safe_transaction','hyperevm']]);
  expect(t.steps.some(s=>s.kind==='wait'||s.kind==='registration')).toBe(false);
  expect(t.steps[1].items.map(i=>i.label)).toEqual(['Let your wallet pay for your plan','On-chain limits']);
 });
 it('ignores a B11 plan built from different contents than B7',()=>{
  expect(trayPlan({...pending,total:5},plan).source.order).toBe('fixed');
 });
 it('says what the owner will do, counting only real steps',()=>{
  expect(traySummary(trayPlan(pending,plan).steps)).toBe('You’ll sign twice and approve 2 transactions in your Safe app. Nothing changes until then.');
  expect(traySummary(fallbackPlan(pending).steps)).toBe('You’ll sign once and approve 2 transactions in your Safe app. Nothing changes until then.');
 });
});

describe('reading the tray',()=>{
 it('uses B7 and B11 when the backend has them',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='get_pending_changes')return pending;if(name==='get_change_plan')return plan;throw new Error(name);});
  const r=await readTray([base,hyper],safes,null);
  expect(r.plan.source).toEqual({contents:'pending_changes',order:'change_plan'});expect(r.partial).toBe(false);
  expect(consoleCall).not.toHaveBeenCalledWith('get_checkout_draft',expect.anything());
 });
 it('without B7, reads each Safe’s draft and the pending proposals, never sample data',async()=>{
  const draft:CheckoutDraft={schema_version:1,scope:sb,revision:2,digest:hash('a'),items:[{id:'d1',intent:{kind:'permission_root',gas_top_up_revision:'g',erc20_allowlist_revision:null,package_ids:['x']}}]};
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{if(name==='get_pending_changes'||name==='get_change_plan')throw notFound();if(name==='get_checkout_draft')return args.safe===base.safe?draft:{...draft,scope:checkoutScope(hyper,safes[1].module),items:[]};throw new Error(name);});
  const r=await readTray([base,hyper],safes,[{id:'prop-9',expires_unix:9,status:'pending'} as never]);
  expect(r.plan.source).toEqual({contents:'drafts',order:'fixed'});
  expect(r.pending.total).toBe(2);
  expect(r.plan.steps.map(s=>s.kind)).toEqual(['signature','safe_transaction']);
  expect(r.plan.steps[1].items[0].label).toBe('Fee top-ups');
 });
 it('without B7, a Safe that can’t be read makes the list partial instead of empty',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='get_checkout_draft')throw new Error('down');throw notFound();});
  const r=await readTray([base],safes,[]);
  expect(r.partial).toBe(true);expect(r.plan.steps).toEqual([]);
 });
});

describe('the review step',()=>{
 const tray=(p=pending,c:ChangePlan|null=plan):TrayRead=>({pending:p,plan:trayPlan(p,c),partial:false});
 it('groups by how each step is approved, with before and after only where Orbit sent them',async()=>{
  await flush(()=>{renderer=create(page(async()=>tray()));});
  const t=text();
  for(const w of ['Changes to approve','Sign your agent’s new limits','Signature','One-time signature','Transaction','Wait','Activating your plan','$5,000','$7,500','Let your wallet pay for your plan','Start','Discard all'])expect(t).toContain(w);
  expect(t).not.toMatch(/caps\.per_tx|permission_root|subscription\b(?! approval)/);
  expect(t).toContain('You’ll sign twice and approve 2 transactions in your Safe app. Nothing changes until then.');
  expect(t).toContain('a Safe smart wallet that you control');
 });
 it('is empty, not sample data, when nothing is pending',async()=>{
  await flush(()=>{renderer=create(page(async()=>tray({mandate:[],checkouts:[],total:0},null)));});
  expect(text()).toContain('Nothing to approve.');
 });
 it('removes a draft item with the draft’s revision, and a refusal reads plainly',async()=>{
  const refusal=Object.assign(new Error('x'),{status:400,body:{error:'x',code:-32602,data:{code:'positions_hold_value',positions:[{safe:base.safe,position_id:'p',label:'Lending USDC',value:'12.5',package_ids:[]}]}}});
  vi.mocked(consoleCall).mockRejectedValue(refusal);
  await flush(()=>{renderer=create(page(async()=>tray(pending,null)));});
  const remove=renderer!.root.findAll(n=>n.type==='button'&&n.props['aria-label']==='Remove On-chain limits')[0];
  await flush(()=>remove.props.onClick());
  expect(consoleCall).toHaveBeenCalledWith('update_checkout_draft',expect.objectContaining({safe:base.safe,expected_revision:3,change:{kind:'remove',item_id:'i-ctl'}}));
  expect(text()).toContain('Some of these positions still hold money.');
  expect(text()).not.toMatch(/positions_hold_value|400/);
 });
 it('keeps Start off until every held removal is confirmed (D3)',async()=>{
  session.set('orbit.changes.held.v1',JSON.stringify([{key:'k1',scope:base,intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],remove_package_ids:['dialectic/usd-yield']},positions:[{safe:base.safe,position_id:'p',label:'Lending USDC',value:'0.01',package_ids:[]}]}]));
  const stage=vi.fn().mockResolvedValue(undefined);
  await flush(()=>{renderer=create(page(async()=>tray(),{stage}));});
  const start=()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0];
  expect(text()).toContain('still holds money');expect(text()).toContain('$0.01');
  expect(start().props.disabled).toBe(true);
  await flush(()=>renderer!.root.findByProps({type:'checkbox'}).props.onChange({target:{checked:true}}));
  expect(start().props.disabled).toBe(false);
  await flush(()=>start().props.onClick());
  expect(stage).toHaveBeenCalledWith(base,expect.objectContaining({remove_package_ids:['dialectic/usd-yield'],confirm_positions_with_value:['p']}));
  expect(session.get('orbit.changes.held.v1')).toBe('[]');
 });
 it('refused again with more positions: shows the new list, asks again, and the next Start sends exactly that list (B10 ruling)',async()=>{
  const intent={kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],remove_package_ids:['dialectic/usd-yield']};
  const row=(id:string,label:string,value:string)=>({safe:base.safe,position_id:id,label,value,package_ids:[]});
  const key=`${base.safe}:${base.chainId}:${JSON.stringify(intent)}`;
  session.set('orbit.changes.held.v1',JSON.stringify([{key,scope:base,intent,positions:[row('p','Lending USDC','0.01')]}]));
  const again=Object.assign(new Error('x'),{status:400,body:{error:'x',code:-32602,data:{code:'positions_hold_value',positions:[row('p','Lending USDC','0.01'),row('q','Lending DAI','3.00')]}}});
  const stage=vi.fn().mockRejectedValueOnce(again).mockResolvedValue(undefined);
  await flush(()=>{renderer=create(page(async()=>tray(),{stage}));});
  const start=()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0];
  const tick=()=>flush(()=>renderer!.root.findByProps({type:'checkbox'}).props.onChange({target:{checked:true}}));
  await tick();await flush(()=>start().props.onClick());
  expect(stage).toHaveBeenNthCalledWith(1,base,expect.objectContaining({confirm_positions_with_value:['p']}));
  // The new list is shown and must be confirmed again; nothing more was sent.
  expect(text()).toContain('$3.00');
  expect(start().props.disabled).toBe(true);
  expect(stage).toHaveBeenCalledTimes(1);
  await tick();await flush(()=>start().props.onClick());
  expect(stage).toHaveBeenNthCalledWith(2,base,expect.objectContaining({confirm_positions_with_value:['p','q']}));
  expect(session.get('orbit.changes.held.v1')).toBe('[]');
 });
 it('which item gets which confirmation after a refusal at Prepare',()=>{
  const P=(o:Record<string,unknown>)=>({kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],...o}) as never;
  const hold={code:'positions_hold_value' as const,positions:[{safe:'base-safe',position_id:'a',label:'',value:'unknown',package_ids:[]}]};
  const changed={code:'positions_changed' as const,changed:[{position_id:'c',what:'x'}]};
  expect(confirmFlag(P({remove_package_ids:['x']}),hold,'base-safe')).toEqual({confirm_positions_with_value:['a']});
  // An update that drops positions meets the value confirm too.
  expect(confirmFlag(P({package_ids:['x'],update:true}),hold,'base-safe')).toEqual({confirm_positions_with_value:['a']});
  expect(confirmFlag(P({package_ids:['x']}),hold,'base-safe')).toBeNull();
  // The changed-positions confirm only ever goes with update: true.
  expect(confirmFlag(P({package_ids:['x'],update:true}),changed,'base-safe')).toEqual({confirm_changed_positions:['c']});
  expect(confirmFlag(P({remove_package_ids:['x']}),changed,'base-safe')).toBeNull();
  expect(confirmFlag({kind:'module_control',review_id:'r'},hold,'base-safe')).toBeNull();
 });
 it('values carry their currency; dollars as before, another code shown as is, unknown stays unknown',()=>{
  expect(positionValue('4025.5')).toBe('$4,025.50');
  expect(positionValue('4025.5','USD')).toBe('$4,025.50');
  expect(positionValue('12','eur')).toBe('12.00 EUR');
  expect(positionValue('unknown','USD')).toBe('Value unknown');
 });
 it('pending changes read the way Orbit words them',()=>{
  const P=(o:Record<string,unknown>)=>({id:'i',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],...o}}) as never;
  expect(draftItemLabel(P({remove_package_ids:['a']}))).toBe('Stop your agent using a package');
  expect(draftItemLabel(P({remove_package_ids:['a','b']}))).toBe('Stop your agent using 2 packages');
  expect(draftItemLabel(P({package_ids:['a'],update:true}))).toBe('Update a package for your agent');
  expect(draftItemLabel(P({package_ids:['a'],remove_package_ids:['b']}))).toBe('Change 2 packages for your agent');
 });
 it('a confirmation names exactly the positions shown for this Safe, deduplicated (B10 ruling)',()=>{
  expect(confirmedIds({code:'positions_hold_value',positions:[{safe:'base-safe',position_id:'a',label:'',value:'1',package_ids:[]},{safe:'eth-safe',position_id:'b',label:'',value:'1',package_ids:[]},{safe:'base-safe',position_id:'a',label:'',value:'1',package_ids:[]}]},'base-safe')).toEqual(['a']);
  expect(confirmedIds({code:'positions_changed',changed:[{position_id:'c',what:'x'},{position_id:'d',what:'y'}]},'base-safe')).toEqual(['c','d']);
 });
 it('a value Orbit couldn’t read shows as unknown, says it may still hold money, and still needs the tick',async()=>{
  const intent={kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],remove_package_ids:['dialectic/usd-yield']};
  session.set('orbit.changes.held.v1',JSON.stringify([{key:'k-u',scope:base,intent,positions:[{safe:base.safe,position_id:'u',label:'Lending USDC',value:'unknown',package_ids:[]}]}]));
  const stage=vi.fn().mockResolvedValue(undefined);
  await flush(()=>{renderer=create(page(async()=>tray(),{stage}));});
  expect(text()).toContain('may still hold money');
  expect(text()).toContain('Value unknown');
  expect(text()).not.toMatch(/\$unknown|NaN/);
  expect(renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0].props.disabled).toBe(true);
  await flush(()=>renderer!.root.findByProps({type:'checkbox'}).props.onChange({target:{checked:true}}));
  await flush(()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0].props.onClick());
  expect(stage).toHaveBeenCalledWith(base,expect.objectContaining({confirm_positions_with_value:['u']}));
 });
 it('never says owner or co-owner',async()=>{
  for(const r of [tray(),tray(pending,null)]){
   await flush(()=>{renderer=create(page(async()=>r));});
   expect(words(text())).not.toMatch(OWNER_WORDS);
  }
  const hold=renderToStaticMarkup(<HoldWarning label="This package" positions={[{safe:'s',position_id:'p',label:'Lending',value:'3',package_ids:[]}]} checked={false} onToggle={()=>{}}/>);
  expect(words(hold)).not.toMatch(OWNER_WORDS);
 });
 it('starts on the first active step and leaves the order to the plan',async()=>{
  vi.mocked(getProposal).mockResolvedValue({proposal:{id:'prop-1',status:'pending',expires_unix:9} as never});
  await flush(()=>{renderer=create(page(async()=>tray()));});
  await flush(()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0].props.onClick());
  const now=renderer!.root.findAll(n=>n.type==='section'&&n.props['aria-current']==='step');
  expect(now.map(n=>n.props['data-step-id'])).toEqual(['mandate:prop-1']);
  expect(text()).toContain('Sign ceremony');
  expect(text()).toContain('Step 1 of 6.');
 });
});

describe('the Safe transaction status (F9)',()=>{
 const pendingStatus={execution_status:'pending' as const,completion_confirmed:false};
 it('shows no wallet count without B5 approvals',()=>{
  for(const s of [pendingStatus,{...pendingStatus,approvals:null,ready_to_run:null}]){
   const lines=safeTimeline('base',s,{sent:true}).map(l=>l.text);
   expect(lines).toEqual(['Waiting for your approval keys in the Safe app','Done on Base','Finishing']);
   expect(lines.join(' ')).not.toMatch(/\d of/);
  }
 });
 it('counts the owner’s own wallets from B5, and skips the count on a one-wallet Safe',()=>{
  const two=safeTimeline('base',{...pendingStatus,approvals:{have:1,need:2,signed_by:[]},ready_to_run:false},{sent:true});
  expect(two.map(l=>l.text)).toContain('1 of your 2 approval keys approved. Approve with one more approval key next');
  expect(two.find(l=>l.text.startsWith('1 of'))?.state).toBe('now');
  const one=safeTimeline('base',{...pendingStatus,approvals:{have:0,need:1,signed_by:[]},ready_to_run:false},{sent:true});
  expect(one.map(l=>l.text).join(' ')).not.toMatch(/of your/);
  expect([...two,...one].map(l=>l.text).join(' ')).not.toMatch(OWNER_WORDS);
 });
 it('is Done on the network once it ran, and Finishing until completion is confirmed',()=>{
  const ran=safeTimeline('hyperevm',{execution_status:'confirmed',completion_confirmed:false},{sent:true});
  expect(ran.find(l=>l.text==='Done on HyperEVM')?.state).toBe('done');
  expect(ran.find(l=>l.text==='Finishing')?.state).toBe('now');
  const finished=safeTimeline('hyperevm',{execution_status:'confirmed',completion_confirmed:true},{sent:true,complete:true});
  expect(finished.every(l=>l.state==='done')).toBe(true);
 });
 it('settling (0.1.6): it ran, Orbit’s own sentence is the current line, and nothing says waiting',()=>{
  const note='Your change ran; Orbit is waiting a minute or two for the network to settle it.';
  for(const exec of ['pending','confirmed'] as const){
   const lines=safeTimeline('base',{execution_status:exec,completion_confirmed:false,run_state:'settling',settling_note:note},{sent:true});
   expect(lines.find(l=>l.text===note)?.state).toBe('now');
   expect(lines.find(l=>l.text==='Waiting for your approval keys in the Safe app')?.state).toBe('done');
   expect(lines.find(l=>l.text==='Finishing')?.state).toBe('todo');
   expect(lines.some(l=>l.state==='problem')).toBe(false);
  }
  // Once complete, settling is over whatever the field still says.
  expect(safeTimeline('base',{execution_status:'confirmed',completion_confirmed:true,run_state:'settling',settling_note:note},{sent:true,complete:true}).every(l=>l.state==='done')).toBe(true);
 });
 it('settling (0.1.8): Orbit’s reason sits under the settling line, as is, and only while settling',()=>{
  const note='Your change ran; Orbit is waiting a minute or two for the network to settle it.';
  const why='Only one network connection answered, so Orbit can’t confirm this on its own word. Add a second connection or your own: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page.';
  const lines=safeTimeline('base',{execution_status:'confirmed',completion_confirmed:false,run_state:'settling',settling_note:note,settling_reason:why},{sent:true});
  expect(lines.find(l=>l.text===note)).toEqual({text:note,state:'now',note:why});
  expect(lines.filter(l=>l.note)).toHaveLength(1);
  expect(lines.some(l=>l.state==='problem')).toBe(false);
  expect(safeTimeline('base',{execution_status:'confirmed',completion_confirmed:false,run_state:'settling',settling_note:note,settling_reason:null},{sent:true}).some(l=>l.note)).toBe(false);
  expect(safeTimeline('base',{execution_status:'confirmed',completion_confirmed:false,run_state:'settling',settling_note:note,settling_reason:'  '},{sent:true}).some(l=>l.note)).toBe(false);
  // Not settling (or finished): a stale reason is never shown.
  expect(safeTimeline('base',{execution_status:'confirmed',completion_confirmed:true,run_state:'settling',settling_note:note,settling_reason:why},{sent:true,complete:true}).some(l=>l.note)).toBe(false);
  expect(safeTimeline('base',{execution_status:'confirmed',completion_confirmed:false,run_state:'ran',settling_reason:why},{sent:true}).some(l=>l.note)).toBe(false);
 });
 it('says plainly when it was refused, superseded or can’t be checked yet',()=>{
  expect(safeTimeline('base',pendingStatus,{sent:true,refused:true})[0].text).toMatch(/refused.*Nothing changed/);
  expect(safeTimeline('base',{execution_status:'not_observed'},{sent:true})[0].text).toMatch(/Prepare again/);
  expect(safeTimeline('base',{execution_status:'unknown'},{sent:true}).map(l=>l.text)).toContain('Orbit can’t check this yet. It keeps trying.');
 });
});

describe('B10 refusals',()=>{
 it('keys on data.code, never the HTTP status',()=>{
  const r=packageRefusal({status:400,body:{data:{code:'positions_changed',changed:[{position_id:'p',what:'the withdraw route changed'}]}}});
  expect(r).toEqual({code:'positions_changed',changed:[{position_id:'p',what:'the withdraw route changed'}]});
  expect(packageRefusal({status:400,body:{data:{code:'something_else'}}})).toBeNull();
  expect(refusalSentence(r!)).toMatch(/^This update changes positions you already have/);
  expect(startBlocked([{key:'a'}],new Set())).toBe(true);expect(startBlocked([{key:'a'}],new Set(['a']))).toBe(false);
 });
});

describe('entry points',()=>{
 it('the chip shows the count and hides at zero',()=>{
  expect(renderToStaticMarkup(<ChangesChip count={0} onOpen={()=>{}}/>)).toBe('');
  expect(words(renderToStaticMarkup(<ChangesChip count={4} onOpen={()=>{}}/>)).replace(/\s+/g,' ').trim()).toBe('4 4 Changes to approve');
 });
 it('keeps the embedded checkout’s own page jumps inside the tray',()=>{
  const navigate=vi.fn(),stay=vi.fn(),nav=trayNavigation(navigate,stay);
  nav({page:'settings',group:'approvals',item:'pending-changes',scope:base,review:{kind:'checkout',id:'r'}});
  nav({page:'changes'});
  expect(navigate).not.toHaveBeenCalled();expect(stay).toHaveBeenCalledTimes(2);
  nav({page:'settings',group:'permissions',item:'mandate',scope:base});expect(navigate).toHaveBeenCalledOnce();
 });
 it('the old item labels come from the draft, not from sample data',()=>{
  const p=pendingFromDrafts([],[{id:'x',expires_unix:1,status:'expired'}]);
  expect(p).toEqual({mandate:[],checkouts:[],total:0});
 });
});

describe('finishing a Safe transaction',()=>{
 const review=():CheckoutReview=>({id:hash('b'),scope:sb,draft_revision:3,draft_digest:hash('a'),safe_tx_hash:hash('c'),json:JSON.stringify({chainId:'8453',meta:{createdFromSafeAddress:sb.expected_safe},transactions:[{to:sb.module,value:'0',data:'0x12'}]}),calls:['Exact module change'],preimage:{version:1},simulation:{verified:true},root:{new_root:hash('d')}});
 it('finalizes after the run is confirmed, then closes the finished draft, and the done page lists what changed',async()=>{
  const r=review(),key=`orbit.checkout.v1:${sb.safe}:${sb.expected_chain_id}:${sb.expected_safe.toLowerCase()}:${sb.module.toLowerCase()}`;
  storage.set(key,r.id);
  const draft:CheckoutDraft={schema_version:1,scope:sb,revision:3,digest:hash('a'),items:[{id:'i-ctl',intent:{kind:'module_control',review_id:'m'}}]};
  const execution={transaction_hash:hash('e'),block_number:5,block_hash:hash('f'),safe_tx_hash:r.safe_tx_hash};
  let finalized=false,closed=false;
  const status=()=>({review:r,execution_status:'confirmed',execution,postconditions_met:true,local_root_active:finalized,completion_confirmed:finalized});
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
   switch(name){
    case 'get_checkout_draft':return closed?{...draft,revision:4,items:[]}:draft;
    case 'get_checkout_review':return {review:r,recovery:'found'};
    case 'get_checkout_status':return status();
    case 'get_checkout_proposal':return {scope:sb,checkout_id:r.id,original_checkout_id:null,safe_tx_hash:r.safe_tx_hash,registration:'registered',proposal_status:'submitted',safe_url:null,remote_status:'found',can_propose:false,can_retry:false,requires_fresh_validation:true,execution_confirmed:false,next:''};
    case 'finalize_checkout':finalized=true;return status();
    case 'close_checkout':closed=true;return {closed:true,draft:{...draft,revision:4,items:[]}};
   }
   throw new Error(name);
  });
  const base1={mandate:[],checkouts:[{...pending.checkouts[0],items:[{item_id:'i-ctl',kind:'module_control' as const}],review_id:r.id}],total:1};
  const read=vi.fn(async():Promise<TrayRead>=>closed?{pending:{mandate:[],checkouts:[],total:0},plan:trayPlan({mandate:[],checkouts:[],total:0},null),partial:false}:{pending:base1,plan:trayPlan(base1,null),partial:false});
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});
  await flush();await flush();
  const calls=vi.mocked(consoleCall).mock.calls.map(c=>c[0]);
  expect(calls).toContain('finalize_checkout');
  expect(calls.indexOf('close_checkout')).toBeGreaterThan(calls.indexOf('finalize_checkout'));
  await flush();
  expect(text()).toContain('Your changes are live');
  expect(text()).toContain('On-chain limits');
 });
});

describe('fallback order without B7/B11: the order that cannot fail, one step at a time (Orbit Dev, 5 Nov)',()=>{
 // HyperEVM's draft listed first, so the test proves the payment-carrying Safe is moved ahead.
 const shuffled:PendingChanges={...pending,checkouts:[pending.checkouts[1],pending.checkouts[0]]};
 it('signs the mandate first, then the Safe whose batch carries the plan payment, then the rest',()=>{
  const steps=fallbackPlan(shuffled).steps;
  expect(steps.map(s=>s.id)).toEqual(['mandate',`checkout:${base.safe}`,`checkout:${hyper.safe}`]);
  expect(steps[1].items.some(i=>i.itemId==='i-sub')).toBe(true);
 });
 it('makes only the first open step active; every later step waits',()=>{
  const steps=fallbackPlan(shuffled).steps;
  expect(steps.map(s=>s.state)).toEqual(['active','pending','pending']);
 });
 it('moves on as earlier steps leave the pending list (a signed proposal, a finished draft)',()=>{
  const afterSign=fallbackPlan({...shuffled,mandate:[]}).steps;
  expect(afterSign.map(s=>[s.id,s.state])).toEqual([[`checkout:${base.safe}`,'active'],[`checkout:${hyper.safe}`,'pending']]);
  const afterBase=fallbackPlan({...shuffled,mandate:[],checkouts:[pending.checkouts[1]]}).steps;
  expect(afterBase.map(s=>[s.id,s.state])).toEqual([[`checkout:${hyper.safe}`,'active']]);
 });
 it('never invents wait or registration steps without the plan',()=>{
  expect(fallbackPlan(shuffled).steps.some(s=>s.kind==='wait'||s.kind==='registration')).toBe(false);
 });
});

describe('paid installs wait for an active plan: "Activating your plan" (Orbit Dev, 5 Nov)',()=>{
 // pending: Base carries the plan payment (i-sub) + a control; HyperEVM installs a package (i-pkg).
 const proPkg={activeRank:0,itemNeeds:{'i-pkg':2}};
 it('holds the paid-install step behind the wait, right after the payment step',()=>{
  const steps=fallbackPlan(pending,{},'drafts',proPkg).steps;
  expect(steps.map(s=>s.id)).toEqual(['mandate',`checkout:${base.safe}`,'activate-plan',`checkout:${hyper.safe}`]);
  const wait=steps[2];
  expect([wait.kind,wait.title,wait.reason]).toEqual(['wait','Activating your plan','plan_activating']);
  expect(steps.map(s=>s.state)).toEqual(['active','pending','pending','pending']);
 });
 it('after the payment batch runs, the wait is the open step until billing shows the tier active',()=>{
  const ran:PendingChanges={...pending,mandate:[],checkouts:[pending.checkouts[1]]};
  expect(fallbackPlan(ran,{},'drafts',proPkg).steps.map(s=>[s.id,s.state])).toEqual([['activate-plan','active'],[`checkout:${hyper.safe}`,'pending']]);
  // Billing reads Pro as active: the wait is gone and the install is the open step.
  expect(fallbackPlan(ran,{},'drafts',{activeRank:2,itemNeeds:{'i-pkg':2}}).steps.map(s=>[s.id,s.state])).toEqual([[`checkout:${hyper.safe}`,'active']]);
 });
 it('a second Base batch with a paid install also waits while the plan is activating',()=>{
  const secondBase:PendingChanges={mandate:[],checkouts:[{...pending.checkouts[0],items:[{item_id:'i-pkg2',kind:'permission_root'}]}],total:1};
  expect(fallbackPlan(secondBase,{},'drafts',{activeRank:0,itemNeeds:{'i-pkg2':1}}).steps.map(s=>s.id)).toEqual(['activate-plan',`checkout:${base.safe}`]);
 });
 it('a free package, or a plan already active for it, never waits',()=>{
  expect(fallbackPlan(pending,{},'drafts',{activeRank:0,itemNeeds:{'i-pkg':0}}).steps.some(s=>s.kind==='wait')).toBe(false);
  expect(fallbackPlan(pending,{},'drafts',{activeRank:1,itemNeeds:{'i-pkg':1}}).steps.some(s=>s.kind==='wait')).toBe(false);
 });
});

describe('the activation gate is only for a plan actually being bought',()=>{
 it('without a payment in the tray and with billing unreadable, nothing waits (the backend refusal speaks instead)',async()=>{
  // Covered end to end by "reading the tray … never sample data": its drafts carry no payment and billing can't be read.
  const noPay:PendingChanges={...pending,checkouts:[pending.checkouts[1]],total:2};
  expect(fallbackPlan(noPay,{},'drafts',undefined).steps.some(s=>s.kind==='wait')).toBe(false);
 });
});

describe('the plan gate reads only what it needs (review I3, M3)',()=>{
 // No contents or order read: the tray reads the Base draft, which installs a Pro-only package; no payment is staged.
 const draft:CheckoutDraft={schema_version:1,scope:sb,revision:2,digest:hash('a'),items:[{id:'d-pkg',intent:{kind:'permission_root',gas_top_up_revision:'g',erc20_allowlist_revision:null,package_ids:['dialectic/pro-only']}}]};
 const billing=(state:string)=>({plan:'Pro',state,state_words:'',next_payment_due:null,auto_renew:{on:false,words:''},status_line:null,notices:[]}) as never;
 const reads=()=>vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_pending_changes'||name==='get_change_plan')throw notFound();
  if(name==='get_checkout_draft')return draft;
  if(name==='list_packages')return {packages:[{package_id:'dialectic/pro-only',access_min_tier:'pro'}]};
  throw new Error(name);
 });
 const catalogCalls=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='list_packages').length;
 it('nothing being bought and the plan active: the slow catalog is never read, nothing waits',async()=>{
  reads();vi.mocked(getBillingRead).mockResolvedValue(billing('current'));
  const r=await readTray([base],safes,[]);
  expect(catalogCalls()).toBe(0);
  expect(r.plan.steps.some(s=>s.kind==='wait')).toBe(false);
 });
 it('billing says activating: the catalog is read and the paid install waits behind "Activating your plan"',async()=>{
  reads();vi.mocked(getBillingRead).mockResolvedValue(billing('activating'));
  const r=await readTray([base],safes,[]);
  expect(catalogCalls()).toBe(1);
  expect(r.plan.steps.map(s=>[s.kind,s.state])).toEqual([['wait','active'],['safe_transaction','pending']]);
 });
 it('just after paying billing reads "unconfirmed": the paid install still waits instead of going to a refusal',async()=>{
  reads();vi.mocked(getBillingRead).mockResolvedValue(billing('unconfirmed'));
  const r=await readTray([base],safes,[]);
  expect(r.plan.steps[0]).toMatchObject({kind:'wait',state:'active'});
 });
 it('billing unreadable and nothing being bought: no invented wait',async()=>{
  reads();vi.mocked(getBillingRead).mockRejectedValue(new Error('offline'));
  const r=await readTray([base],safes,[]);
  expect(catalogCalls()).toBe(0);
  expect(r.plan.steps.some(s=>s.kind==='wait')).toBe(false);
 });
});

describe('the done page says live only with evidence (review I1)',()=>{
 const one:PendingChanges={mandate:[{proposal_id:'prop-1',created_unix:1,expires_unix:2,origin:'agent_mcp',change_count:1}],checkouts:[],total:1};
 const empty:PendingChanges={mandate:[],checkouts:[],total:0};
 const readOf=(seq:{p:PendingChanges;partial:boolean}[])=>{let n=0;return vi.fn(async():Promise<TrayRead>=>{const r=seq[Math.min(n++,seq.length-1)];return {pending:r.p,plan:trayPlan(r.p,null),partial:r.partial};});};
 const start=async()=>flush(()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0].props.onClick());
 it('a partial, empty read after Start shows nothing new: no done page, the step stays',async()=>{
  vi.mocked(getProposal).mockResolvedValue({proposal:{id:'prop-1',status:'pending',expires_unix:9} as never});
  await flush(()=>{renderer=create(page(readOf([{p:one,partial:false},{p:empty,partial:true}])));});
  await start();await flush();
  expect(text()).not.toContain('Your changes are live');
  expect(text()).not.toContain('Nothing left to approve here');
  expect(renderer!.root.findAll(n=>n.props['data-step-id']!==undefined&&n.type==='section').length).toBeGreaterThan(0);
  // …but it still says the list may be incomplete while the newest read is partial.
  expect(text()).toContain('this list may be incomplete');
 });
 it('an expired proposal leaves the tray: it says so, nothing claims to be live',async()=>{
  vi.mocked(getProposal).mockResolvedValue({proposal:{id:'prop-1',status:'expired',expires_unix:2} as never});
  await flush(()=>{renderer=create(page(readOf([{p:one,partial:false},{p:empty,partial:false}])));});
  await start();await flush();await flush();
  expect(text()).not.toContain('Your changes are live');
  expect(text()).toContain('Nothing left to approve here');
  expect(text()).toContain('This request ran out of time. Nothing changed.');
 });
 it('an approved proposal leaving the tray is live',async()=>{
  vi.mocked(getProposal).mockResolvedValue({proposal:{id:'prop-1',status:'approved',expires_unix:9} as never});
  await flush(()=>{renderer=create(page(readOf([{p:one,partial:false},{p:empty,partial:false}])));});
  await start();await flush();await flush();
  expect(text()).toContain('Your changes are live');
 });
 it('a Safe change that leaves the read without a confirmed completion is never called live',async()=>{
  const ck:PendingChanges={mandate:[],checkouts:[{...pending.checkouts[0],items:[{item_id:'i-ctl',kind:'module_control'}]}],total:1};
  vi.mocked(consoleCall).mockImplementation(async()=>{throw new Error('offline');});
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={readOf([{p:ck,partial:false},{p:empty,partial:false}])}/>);});
  await start();await flush();await flush();
  expect(text()).not.toContain('Your changes are live');
  expect(text()).toContain('No longer waiting here. Activity shows what happened.');
 });
 it('each proposal status has its own words; only approved/activated is in force',()=>{
  expect(['approved','activated','pending','signed','executing','expired','rejected','weird'].map(proposalOutcome))
   .toEqual(['applied','applied','unsigned','waiting','waiting','expired','declined','unknown']);
  expect(signatureSettledWords('approved')).toBe('This signature is done.');
  expect(signatureSettledWords('expired')).toBe('This request ran out of time. Nothing changed.');
  expect(signatureSettledWords('rejected')).toBe('Declined. Nothing changed.');
  expect(signatureSettledWords('mystery')).not.toContain('done');
 });
});

describe('a Safe change that finished out of sight is read from Orbit (review N4, N5)',()=>{
 const empty:PendingChanges={mandate:[],checkouts:[],total:0};
 const ck:PendingChanges={mandate:[],checkouts:[{...pending.checkouts[0],items:[{item_id:'i-ctl',kind:'module_control'}]}],total:1};
 const readOf=(seq:PendingChanges[])=>{let n=0;return vi.fn(async():Promise<TrayRead>=>{const p=seq[Math.min(n++,seq.length-1)];return {pending:p,plan:trayPlan(p,null),partial:false};});};
 const r:CheckoutReview={id:hash('b'),scope:sb,draft_revision:3,draft_digest:hash('a'),safe_tx_hash:hash('c'),json:JSON.stringify({chainId:'8453',meta:{createdFromSafeAddress:sb.expected_safe},transactions:[{to:sb.module,value:'0',data:'0x12'}]}),calls:['Exact module change'],preimage:{version:1},simulation:{verified:true},root:{new_root:hash('d')}};
 const done={review:r,execution_status:'confirmed',execution:{transaction_hash:hash('e'),block_number:5,block_hash:hash('f'),safe_tx_hash:r.safe_tx_hash},postconditions_met:true,local_root_active:true,completion_confirmed:true};
 const orbit=(review:CheckoutReview|null,state:unknown)=>vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_checkout_review')return {review,recovery:review?'found':'empty'};
  if(name==='get_checkout_status')return state;
  throw new Error(name);
 });
 const start=async()=>flush(()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0].props.onClick());
 it('its last review, frozen from this flow’s draft, confirmed complete: live',async()=>{
  orbit(r,done);
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={readOf([ck,empty])}/>);});
  await start();await flush();await flush();
  expect(text()).toContain('Your changes are live');
 });
 // Orbit finished and closed the change itself, so its latest review reads empty; the review this
 // flow saw is asked by its id and the change is called live, never "nothing changed".
 it('a review Orbit closed itself is read by the id this flow saw',async()=>{
  const seen:PendingChanges={...ck,checkouts:[{...ck.checkouts[0],review_id:r.id}]};
  vi.mocked(consoleCall).mockImplementation(async(name:string,args?:unknown)=>{
   const id=(args as {id?:string|null}|undefined)?.id??null;
   if(name==='get_checkout_review')return id===r.id?{review:r,recovery:'found'}:{review:null,recovery:'empty'};
   if(name==='get_checkout_status')return done;
   throw new Error(name);
  });
  // A review on record means the flow has started; there is no Start to press. The tray reads again on its own.
  vi.useFakeTimers();
  try{
   await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={readOf([seen,empty])}/>);});
   await flush(()=>{vi.advanceTimersByTime(TRAY_RECHECK_MS);});
   await flush();await flush();
  }finally{vi.useRealTimers();}
  expect(text()).toContain('Your changes are live');
  expect(text()).not.toContain('No longer waiting here');
 });
 it('a review from another draft, or one not confirmed, is not this change',async()=>{
  orbit({...r,draft_digest:hash('9')},done);
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={readOf([ck,empty])}/>);});
  await start();await flush();await flush();
  expect(text()).not.toContain('Your changes are live');
  await act(async()=>{renderer?.unmount();});
  orbit(r,{...done,completion_confirmed:false});
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={readOf([ck,empty])}/>);});
  await start();await flush();await flush();
  expect(text()).not.toContain('Your changes are live');
  expect(text()).toContain('No longer waiting here. Activity shows what happened.');
 });
 it('a proposal still pending is "not signed yet", never "signed"',()=>{
  expect(proposalOutcome('pending')).toBe('unsigned');
  expect(signatureSettledWords('pending')).toBe('Not signed yet. Nothing changed.');
 });
});

describe('steps the page must handle',()=>{
 const review=():CheckoutReview=>({id:hash('b'),scope:sb,draft_revision:3,draft_digest:hash('a'),safe_tx_hash:hash('c'),json:JSON.stringify({chainId:'8453',meta:{createdFromSafeAddress:sb.expected_safe},transactions:[{to:sb.module,value:'0',data:'0x12'}]}),calls:['Exact module change'],preimage:{version:1},simulation:{verified:true},root:null});
 const execution=(r:CheckoutReview)=>({transaction_hash:hash('e'),block_number:5,block_hash:hash('f'),safe_tx_hash:r.safe_tx_hash});
 const closePlan=(state:'active'|'blocked'):ChangePlan=>({pending_total:1,steps:[
  {id:`close:${base.safe}`,kind:'local',network:'base',safe:base.safe,title:'Closing your finished changes on Base',after:[],reason_code:'close_checkout',state,items:[]},
  {id:`safe_transaction:${base.safe}`,kind:'safe_transaction',network:'base',safe:base.safe,title:'Approve your changes on Base',after:[`close:${base.safe}`],reason_code:'checkout_draft',state:'pending',registration:null,items:[{source:'checkout',item_id:'i-ctl',label:'module_control',before:null,after:null}]},
 ]});
 const one={mandate:[],checkouts:[{...pending.checkouts[0],items:[{item_id:'i-ctl',kind:'module_control' as const}]}],total:1};
 const mock=(complete:boolean)=>{
  const r=review();
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
   switch(name){
    case 'get_checkout_review':return {review:r,recovery:'found'};
    case 'get_checkout_status':return {review:r,execution_status:'confirmed',execution:execution(r),postconditions_met:true,local_root_active:false,completion_confirmed:complete};
    case 'close_checkout':return {closed:true,draft:{schema_version:1,scope:sb,revision:4,digest:hash('a'),items:[]}};
   }
   throw new Error(name);
  });
 };
 it('an active close step: the page closes that Safe’s finished review once, with no signature, then reads the plan again',async()=>{
  mock(true);
  const read=vi.fn(async():Promise<TrayRead>=>({pending:one,plan:trayPlan(one,closePlan('active')),partial:false}));
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});
  await flush();await flush();
  const closes=vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='close_checkout');
  expect(closes).toHaveLength(1);
  expect(closes[0][1]).toMatchObject({safe:base.safe,id:hash('b')});
  expect(read.mock.calls.length).toBeGreaterThan(1);
  expect(text()).toContain('Closing your finished changes on Base');
  expect(text()).toContain('On-chain limits');
 });
 it('a review Orbit doesn’t confirm complete is never closed by the page',async()=>{
  mock(false);
  const read=vi.fn(async():Promise<TrayRead>=>({pending:one,plan:trayPlan(one,closePlan('active')),partial:false}));
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});
  await flush();await flush();
  expect(vi.mocked(consoleCall).mock.calls.some(c=>c[0]==='close_checkout')).toBe(false);
 });
 it('a close that fails is retried once per plan read, never in a loop',async()=>{
  const r=review();
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
   switch(name){
    case 'get_checkout_review':return {review:r,recovery:'found'};
    case 'get_checkout_status':return {review:r,execution_status:'confirmed',execution:execution(r),postconditions_met:true,local_root_active:false,completion_confirmed:true};
    case 'close_checkout':throw new Error('refused');
   }
   throw new Error(name);
  });
  const read=vi.fn(async():Promise<TrayRead>=>({pending:one,plan:trayPlan(one,closePlan('active')),partial:false}));
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});
  for(let i=0;i<6;i++)await flush();
  const closes=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='close_checkout').length;
  expect(read).toHaveBeenCalledTimes(1);
  expect(closes()).toBe(1);
  // The next normal plan read tries again, once.
  await flush(()=>renderer!.update(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>));
  await flush(()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0]?.props.onClick());
  for(let i=0;i<6;i++)await flush();
  expect(closes()).toBe(read.mock.calls.length);
 });
 it('a blocked transaction says why for the reasons the owner can act on; anything else keeps the plain line',async()=>{
  const blocked=(reason:string):ChangePlan=>({pending_total:1,steps:[{id:`safe_transaction:${base.safe}`,kind:'safe_transaction',network:'base',safe:base.safe,title:'Approve your changes on Base',after:[],reason_code:reason,state:'blocked',registration:null,items:[{source:'checkout',item_id:'i-ctl',label:'module_control',before:null,after:null}]}]});
  for(const [reason,words] of [['review_must_be_replaced','An earlier approval for this wallet is still open.'],['draft_invalid','Your saved changes for this wallet couldn’t be read.']] as const){
   await flush(()=>{renderer=create(page(async()=>({pending:one,plan:trayPlan(one,blocked(reason)),partial:false})));});
   expect(text()).toContain(words);
   expect(text()).not.toContain(reason);
   await flush(()=>renderer!.unmount());renderer=undefined;
  }
 });
});

describe('removals in the plan',()=>{
 const removal={id:'rm',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],remove_package_ids:['dialectic/old']}} as never;
 const one={mandate:[],checkouts:[{...pending.checkouts[0],items:[{item_id:'rm',kind:'permission_root' as const}]}],total:1};
 const removePlan=(withSafe:boolean):ChangePlan=>({pending_total:1,steps:[
  {id:`safe_transaction:${base.safe}`,kind:'safe_transaction',network:'base',safe:base.safe,title:'Approve your changes on Base',after:[],reason_code:'removal_needs_no_signature',state:'blocked',registration:null,items:[{source:'checkout',item_id:'rm',label:'permission_root',before:null,after:null}]},
  // As Orbit sends it (owner/change_plan.rs `push` sets safe and network); without them the Safe comes from the id.
  {id:`remove:${base.safe}`,kind:'local',network:withSafe?'base':null,safe:withSafe?base.safe:null,title:'Remove the package from Orbit',after:[],reason_code:'remove_package',state:'active',items:[]},
 ]});
 for(const withSafe of [true,false])it(`a removal with nothing to sign: its own step, Remove now runs remove_package and takes the item out, no signature (${withSafe?'as Orbit sends it':'no safe on the step: from its id'})`,async()=>{
  let draft:CheckoutDraft={schema_version:1,scope:sb,revision:3,digest:hash('a'),items:[removal]};
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
   if(name==='get_checkout_draft')return structuredClone(draft);
   if(name==='remove_package')return {removed:true};
   if(name==='update_checkout_draft'){draft={...draft,revision:4,items:[]};return structuredClone(draft);}
   throw new Error(name);
  });
  const read=vi.fn(async():Promise<TrayRead>=>({pending:one,plan:trayPlan(one,removePlan(withSafe)),partial:false}));
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});
  expect(text()).toContain('Nothing to sign here. Remove the package in its own step.');
  expect(text()).toContain('No signature');
  await flush(()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start')[0].props.onClick());
  await flush(()=>renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Remove now')[0].props.onClick());
  const calls=vi.mocked(consoleCall).mock.calls;
  expect(calls.filter(([n])=>n==='remove_package').map(([,x])=>x)).toEqual([{safe:base.safe,package_id:'dialectic/old'}]);
  expect(calls.filter(([n])=>n==='update_checkout_draft').map(([,x])=>(x as {change:unknown}).change)).toEqual([{kind:'remove',item_id:'rm'}]);
  expect(calls.some(([n])=>/prepare|propose|sign/.test(n))).toBe(false);
 });
 it('a step blocked for a reason the owner settles inside it opens; other blocks don’t',()=>{
  const step=(id:string,state:TrayStep['state'],reason:string):TrayStep=>({id,kind:'safe_transaction',title:id,network:'base',safe:base.safe,items:[],state,reason,registration:null});
  expect(currentStep([step('a','blocked','positions_hold_value')])?.id).toBe('a');
  expect(currentStep([step('a','blocked','review_must_be_replaced')])?.id).toBe('a');
  expect(currentStep([step('a','blocked','removal_needs_root_record')])).toBeNull();
  expect(currentStep([step('a','blocked','removal_needs_no_signature'),step('b','active','remove_package')])?.id).toBe('b');
 });
});
