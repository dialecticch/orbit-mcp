import {afterEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall,getModuleSettings,getRecipients} from '../api';
import type {Field,Interview} from './MandatePanel';
import {PROPOSAL_GONE} from './AgentRules';
import {topUpWords} from './OnchainLimits';
import {isWaitChoice} from '../components/WaitChoice';
import {RulesPage,agentProposal,type RulesPageProps} from './RulesPage';
import {agentSavebarMessage,belowMinimum,notBelowPair,recipientWords,changedFields,onchainSavebarMessage,recipients,ruleValue,changedCells,rulesSavebarMessage} from './rulesModel';
import {parseOwnerNavigation,serializeOwnerNavigation,type OwnerRoute,type SafeScope} from './ownerNavigation';
import {scopedRoute,sidebarItemOf} from './sidebarModel';
import type {ControlSnapshot} from './OnchainControlsPanel';
import type {GasStatus} from '../wizard/GasTopUp';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getModuleSettings:vi.fn(()=>new Promise(()=>{})),getPlanLayout:vi.fn(()=>new Promise(()=>{})),getRecipients:vi.fn(()=>new Promise(()=>{}))}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.mocked(consoleCall).mockReset();vi.mocked(getModuleSettings).mockReset();});

const recipient='0xfa4e5afe00ca'+'0'.repeat(28);
const field=(k:string,baseline:string|null):Field=>({field:`global.${k}`,question:k,accepts:'',baseline,rationale:'Because.',decided:true});
const interview:Interview={base_fingerprint:'0x'+'a'.repeat(64),stage:'revision',safes:['base-safe'],undecided:[],next:'',note:'',fields:[
 field('caps.per_tx','5000'),field('caps.daily_deployment','15000'),field('caps.per_token','none'),
 field('caps.per_target',`${recipient}=10000`),field('caps.per_target_daily',`${recipient}=20000`),
 field('review.mode','explicit_approval'),field('review.above_per_tx','2500'),field('review.window_s','3600'),
 field('cadence.max_actions_per_hour','12'),field('staleness.l1_after_s','3600'),field('scope.allow_debt_positions','yes'),
 field('circuit_breaker.enabled','yes'),field('circuit_breaker.max_window_loss_bps_of_nav','300'),field('caps.max_perp_leverage','5'),
 field('auto_renew','none'),
]};
const values=Object.fromEntries(interview.fields.map(f=>[f.field,f.baseline??'']));
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const eth:SafeScope={safe:'mainnet-safe',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
const hyper:SafeScope={safe:'hyper-safe',chain:'hyperevm',chainId:999,address:'0x'+'4'.repeat(40)};
const ALL=[base,eth,hyper];
const MOD='0x'+'3'.repeat(40);

describe('Rules model',()=>{
 it('shows signed values in plain words',()=>{
  expect(ruleValue('global.caps.per_tx','5000')).toBe('$5,000');
  // The same plain reading as the limits review.
  expect(ruleValue('global.circuit_breaker.max_window_loss_bps_of_nav','300')).toBe('3% of everything in your Orbit wallets');
  expect(ruleValue('global.review.window_s','3600')).toBe('1 hour');
  expect(ruleValue('global.review.mode','veto_window')).toBe('Goes ahead unless you object');
  expect(ruleValue('global.caps.max_perp_leverage','no cap')).toBe('No limit');
  expect(ruleValue('global.caps.per_tx','none')).toBe('No limit');
  expect(ruleValue('global.scope.allow_debt_positions','yes')).toBe('Yes');
 });
 it('counts changes against what is signed, and says you sign once',()=>{
  expect(changedFields(interview.fields,{...values,'global.caps.per_tx':'7500','global.caps.per_token':''})).toEqual(['global.caps.per_tx']);
  expect(agentSavebarMessage(0)).toBe('No changes yet.');
  expect(agentSavebarMessage(2)).toBe("2 changes. You'll sign once to apply them.");
 });
 it('counts on-chain changes per network: one Safe transaction each',()=>{
  const chainOf=(s:string)=>s==='base-safe'?'base':'mainnet';
  const cells=changedCells({'swap_loss_bps@base-safe':'40','swap_cooldown_seconds@base-safe':'60','swap_loss_bps@mainnet-safe':'40','bridge_cooldown_seconds@mainnet-safe':'0'},()=> '0');
  expect(cells).toHaveLength(3);
  expect(onchainSavebarMessage(cells,chainOf)).toBe("3 changes on Base and Ethereum. That's 2 wallet transactions.");
  expect(onchainSavebarMessage(cells.slice(0,1),chainOf)).toBe("1 change on Base. That's 1 wallet transaction.");
  expect(onchainSavebarMessage([],chainOf)).toBe('No changes yet.');
 });
 it('reads recipients with both caps',()=>{
  expect(recipients(`${recipient}=10000`,`${recipient.toUpperCase().replace('0X','0x')}=20000`)).toEqual([{address:recipient,perTransfer:'10000',perDay:'20000'}]);
  expect(recipients('none',null)).toEqual([]);
 });
});


const snapshot=(scope:SafeScope,swap:string,wait='30'):ControlSnapshot=>({machine:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe:scope.address,module:MOD,block:1,inventory_complete:true,inventory_note:'',
 state:{root:'0x',mode:2,accounting_currency:'0x'+'0'.repeat(40),feeds:{a:{},b:{}} as never,feed_thresholds_seconds:{},swappers:{s:{}} as never,module_code_hash:'0x',owners:[],threshold:'1',
  controls:{values:{swap_loss_bps:swap,position_increase_loss_bps:'50',position_decrease_loss_bps:'100',swap_cooldown_seconds:'30',instruction_cooldown_seconds:wait,bridge_cooldown_seconds:'0'},bridge_loss_bps:{},bridge_recipients:[{destination_chain_id:'1',recipient:eth.address,allowed:true}]}}});
const gas={package_installed:true,operator_address:'0x'+'5'.repeat(40),guardian_address:'0x'+'6'.repeat(40),draft:{values:{unit:'ETH'}},active_permission:{status:'permission_available',permissions:[{action:'a',recipient:'0x'+'5'.repeat(40),amount_base_units:'500000000000000'}]}} as unknown as GasStatus;
const scopeOf=(args:unknown)=>ALL.find(s=>s.safe===(args as {safe:string}).safe)!;
const TOKEN='0x'+'7'.repeat(40);
/** Orbit's answers for the page: the interview, the saved names and each wallet's reads. */
function orbit({iv=interview,wait='30',moduleFails=false,tool}:{iv?:Interview;wait?:string;moduleFails?:boolean;tool?:(name:string,args:Record<string,unknown>)=>unknown}={}) {
 vi.mocked(consoleCall).mockImplementation(async(name:string,raw:unknown)=>{const args=(raw??{}) as Record<string,unknown>;
  const own=tool?.(name,args);if(own!==undefined)return own as never;
  const s=args.safe?scopeOf(args):undefined,where={chain:s?.chain,safe:s?.safe,safe_address:s?.address};
  switch(name){
   case 'propose_global_mandate':return (args.answers?{proposal_id:'p-1'}:iv) as never;
   case 'list_owner_targets':return {targets:[{recipient,label:'Cold wallet'}]} as never;
   case 'get_gas_top_up':return {...gas,...where,draft:{values:{unit:'ETH'},safe_address:s?.address}} as never;
   case 'get_erc20_allowlist':return {...where,active:{status:'active',permissions:[{token_address:TOKEN,recipient}]},token_symbols:{[TOKEN]:'USDC'},known_tokens:[{token_address:TOKEN,symbol:'USDC'}],draft:{entries:[],revision:'r',skipped:false,safe_address:s?.address},confirmed:true,diff:{added:[],removed:[]}} as never;
   case 'get_perp_permissions':return {active:{markets:[{label:'BTC'}]}} as never;
  }
  return new Promise(()=>{}) as never;
 });
 vi.mocked(getModuleSettings).mockImplementation(async(safe:string)=>{if(moduleFails)throw new Error('offline');return {machine:safe,snapshot:snapshot(ALL.find(s=>s.safe===safe)!,'50',wait)} as never;});
}
const safes=ALL.map(s=>({name:s.safe,module:MOD})) as never;
async function show(p:Partial<RulesPageProps>={}) {
 await act(async()=>{view=create(<RulesPage scopes={[base]} safes={safes} home={base} onOpenProposal={()=>{}} onProposed={()=>{}} onStaged={()=>{}} {...p}/>);});
}
const words=(n:{children:unknown[]}):string=>n.children.map(c=>typeof c==='string'?c:words(c as {children:unknown[]})).join('');
const json=()=>words(view!.root as never);
const button=(label:string|RegExp)=>view!.root.findAllByType('button').find(b=>typeof label==='string'?words(b)===label:label.test(words(b)));
const press=async(label:string|RegExp)=>{const b=button(label);if(!b)throw new Error(`no button ${label}`);await act(async()=>b.props.onClick());};
/** Opens (or closes) a row by its id. */
const row=async(id:string)=>{const b=view!.root.findAll(n=>n.type==='button'&&n.props.className==='v-rh'&&n.parent?.props['data-row']===id)[0];if(!b)throw new Error(`no row ${id}`);await act(async()=>b.props.onClick());};
const input=(label:string)=>view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']===label)[0];
const select=(label:string)=>view!.root.findAll(n=>n.type==='select'&&n.props['aria-label']===label)[0];
const bar=()=>words(view!.root.findAll(n=>n.props.className==='v-savebar-text')[0]);
const submits=()=>vi.mocked(consoleCall).mock.calls.filter(([,a])=>!!(a as {answers?:unknown}).answers).map(([,a])=>a as {answers:Record<string,string>;expected_base:string;based_on_proposal?:string});
const showMore=async(part:'all'|'net')=>{const all=view!.root.findAll(n=>n.type==='button'&&/^Show \d+ more rules$/.test(words(n)));await act(async()=>all[part==='all'?0:all.length-1].props.onClick());};

describe('Rules page: one page, the agent rules first',()=>{
 it('shows the main rules from the real read, then the network’s own limits; the rest on request',async()=>{
  orbit();await show({scopes:[base,eth],scope:base});
  for(const t of ['All your wallets','Orbit checks these before every action.','Spending','Most it can put in one action','$5,000','Asking you first','Waits for your approval','Losses','3%','of everything in your Orbit wallets','Risk',
   'Base only','Your Base wallet keeps these itself, even if Orbit is offline.','Sending tokens','Cold wallet','USDC · $10,000 per transfer, $20,000 per day','Add a wallet','Price protection','0.5%'])expect(json()).toContain(t);
  for(const t of ['Pace','Other rules','Fee top-ups','Perp markets'])expect(json()).not.toContain(t);
  expect(view!.root.findAll(n=>n.type==='input'||n.type==='select')).toHaveLength(0);
  expect(json()).not.toMatch(/global\.|caps\./);
  await showMore('all');
  for(const t of ['Pace','Actions per hour','Old prices','Other rules','Automatic renewal','Show fewer rules'])expect(json()).toContain(t);
  await showMore('net');
  for(const t of ['Waiting times','30 seconds','Fee top-ups','0.0005 ETH','Moving between networks','Your Ethereum wallet','Prices and swaps','2 tokens','1 service'])expect(json()).toContain(t);
 });
 it('a rule opens in place with its help and editor; the change goes to the bar and one signature sends the full set',async()=>{
  orbit();const onProposed=vi.fn();await show({onProposed});
  await row('a:caps.per_tx');
  expect(json()).toContain('Anything bigger is refused.');
  await act(async()=>input('Most it can put in one action').props.onChange({target:{value:'7500'}}));
  expect(bar()).toBe('1 change. You’ll sign once to apply it.');
  expect(json()).toContain('$7,500');
  await press('Review and sign');
  const sent=submits()[0];
  expect(sent.expected_base).toBe(interview.base_fingerprint);
  expect(Object.keys(sent.answers)).toHaveLength(interview.fields.length);
  expect(sent.answers['global.caps.per_tx']).toBe('7500');
  expect(onProposed).toHaveBeenCalledWith('p-1');
 });
 it('a choice is a select; Undo puts the signed value back and the bar goes',async()=>{
  orbit();await show();
  await row('a:review.mode');
  expect(select('How it asks')).toBeTruthy();
  await act(async()=>select('How it asks').props.onChange({target:{value:'veto_window'}}));
  expect(bar()).toBe('1 change. You’ll sign once to apply it.');
  await press('Undo');
  expect(view!.root.findAll(n=>n.props.className==='v-savebar-text')).toHaveLength(0);
 });
 it('edits in the units shown; the answers go out as basis points and seconds (review I2)',async()=>{
  orbit();await show();
  await row('a:circuit_breaker.max_window_loss_bps_of_nav');
  const loss=()=>input('Pause when losses in one window reach, in percent');
  expect(loss().props.value).toBe('3');
  await act(async()=>loss().props.onChange({target:{value:'2.5'}}));
  await showMore('all');await row('a:review.window_s');
  const wait=input('How long a request waits, in hours');
  expect(wait.props.value).toBe('1');
  await act(async()=>wait.props.onChange({target:{value:'5'}}));
  expect(bar()).toBe('2 changes. You’ll sign once to apply them.');
  await press('Review and sign');
  expect(submits()[0].answers['global.circuit_breaker.max_window_loss_bps_of_nav']).toBe('250');
  expect(submits()[0].answers['global.review.window_s']).toBe('18000');
 });
 it('a value that can’t be used says why in plain words and blocks Review',async()=>{
  orbit();await show();
  await row('a:circuit_breaker.max_window_loss_bps_of_nav');
  await act(async()=>input('Pause when losses in one window reach, in percent').props.onChange({target:{value:'150'}}));
  expect(json()).toContain('Enter a percentage from 0 to 100, with up to 2 decimals.');
  expect(bar()).toBe('Fix the values marked in red first.');
  expect(button('Review and sign')!.props.disabled).toBe(true);
  expect(json()).not.toMatch(/uint|basis points|[0-9] ?bps/);
 });
 it('says when your agent proposed new rules, and links to the existing review',async()=>{
  orbit();
  const proposal={id:'prop-1',origin:'agent_mcp',status:'pending'} as never;
  expect(agentProposal([proposal])).toBe(proposal);expect(agentProposal([{id:'x',origin:'owner_console',status:'pending'} as never])).toBeNull();
  const open=vi.fn();await show({pendingProposal:proposal,onOpenProposal:open});
  expect(json()).toContain('Your agent proposed new rules. Nothing changes until you sign.');
  await press('Review and sign');
  expect(open).toHaveBeenCalledWith('prop-1');
 });
 it('an old link to the on-chain limits is still its own address, and switching wallets keeps it',()=>{
  const route:OwnerRoute={page:'rules',section:'onchain',scope:base};
  expect(parseOwnerNavigation(serializeOwnerNavigation(route))).toEqual({kind:'route',route});
  expect(scopedRoute(route,eth)).toEqual({page:'rules',section:'onchain',scope:eth});
  expect(sidebarItemOf(route)).toBe('rules');
 });
});

describe('Rules page: the limits a wallet keeps itself',()=>{
 it('price protection is typed in percent; with an agent rule too, the bar counts both signatures',async()=>{
  orbit();await show({stage:vi.fn(async()=>{})});
  await row('n:swap_loss_bps');
  expect(json()).toContain('A swap that would lose more than this is refused.');
  const cell=()=>input('On a swap on Base, in percent');
  expect(cell().props.value).toBe('0.5');
  await act(async()=>cell().props.onChange({target:{value:'0.45'}}));
  expect(bar()).toBe('1 change. You’ll sign once to apply it.');
  await act(async()=>cell().props.onChange({target:{value:'0.455'}}));
  expect(json()).toContain('Enter a percentage from 0 to 100, with up to 2 decimals.');
  await act(async()=>cell().props.onChange({target:{value:'0.4'}}));
  await row('a:caps.per_tx');
  await act(async()=>input('Most it can put in one action').props.onChange({target:{value:'7500'}}));
  expect(bar()).toBe('2 changes. You’ll sign 2 times to apply them.');
  const seen=view!.root.findAll(()=>true).flatMap(n=>[...n.children.filter((c):c is string=>typeof c==='string'),...(typeof n.props['aria-label']==='string'?[n.props['aria-label'] as string]:[])]).join(' | ');
  for(const raw of [/\bbps\b/,/basis points/i,/uint/i,/\bmodule\b/i,/\d s\b/])expect(seen).not.toMatch(raw);
 });
 it('a waiting time is one of Orbit’s four choices; 0 is never offered; an unset value shows as it is (review N7)',async()=>{
  orbit();await show();await showMore('net');
  await row('n:swap_cooldown_seconds');
  const opts=(p:ReturnType<typeof select>)=>p.findAll(n=>n.type==='option').map(o=>[o.props.value,words(o)]);
  expect(opts(select('Between swaps on Base'))).toEqual([['30','30 seconds'],['120','2 minutes'],['600','10 minutes'],['1800','30 minutes']]);
  await row('n:bridge_cooldown_seconds');
  const bridge=select('Between moves to another network on Base');
  expect(bridge.props.value).toBe('0');
  expect(opts(bridge)).toEqual([['0','Not set yet'],['30','30 seconds'],['120','2 minutes'],['600','10 minutes'],['1800','30 minutes']]);
  expect(isWaitChoice('600')).toBe(true);
  for(const w of ['0','60','86400','','1e3','030','30.0',' 30','+30'])expect(isWaitChoice(w)).toBe(false);
 });
 it('an off-list current wait (90 s) shows as it is, keeping it is no change, and Review refuses an off-list draft',async()=>{
  orbit({wait:'90'});const stage=vi.fn(async()=>{});await show({stage});await showMore('net');
  await row('n:instruction_cooldown_seconds');
  const pick=()=>select('Between repeats of the same action on Base');
  expect(pick().props.value).toBe('90');
  expect(pick().findAll(n=>n.type==='option').map(o=>words(o))).toEqual(['90 seconds','30 seconds','2 minutes','10 minutes','30 minutes']);
  expect(changedCells({'instruction_cooldown_seconds@base-safe':'90'},()=> '90')).toEqual([]);
  await act(async()=>pick().props.onChange({target:{value:'60'}}));
  await press('Review and sign');
  expect(stage).not.toHaveBeenCalled();
  expect(json()).toContain('This value can’t be used here.');
 });
 it('a wallet that can’t be read says so in its topic, with its own retry',async()=>{
  orbit({moduleFails:true});await show();
  expect(json()).toContain('Couldn’t read Base just now');
  const before=vi.mocked(getModuleSettings).mock.calls.length;
  await press('Try again');
  expect(vi.mocked(getModuleSettings).mock.calls.length).toBeGreaterThan(before);
  // The agent rules still show.
  expect(json()).toContain('$5,000');
 });
 it('limits that aren’t a number open their existing editor inside the row',async()=>{
  orbit();const panelFor=vi.fn((item:string,s:SafeScope)=>`panel ${item} ${s.safe}`);await show({panelFor:panelFor as never});
  await showMore('net');
  await row('n:fee-operator');
  expect(json()).toContain('panel gas-top-ups base-safe');
  await row('n:add-wallet');
  expect(json()).toContain('panel token-transfers base-safe');
  await row('n:feeds');
  expect(json()).toContain('panel feeds-swappers base-safe');
 });
 it('All chains: one network at a time, picked in the part; perps only where Hyperliquid is',async()=>{
  orbit();await show({scopes:ALL});
  expect(json()).toContain('Base only');expect(json()).not.toContain('Perp markets');
  await act(async()=>view!.root.findAll(n=>n.type==='button'&&n.props['data-seg-option']==='hyper-safe')[0].props.onClick());
  expect(json()).toContain('HyperEVM only');expect(json()).toContain('Perp markets');expect(json()).toContain('BTC');
 });
 it('names fee top-ups by the wallet they pay',()=>{
  expect(topUpWords(gas,'operator')).toBe('0.0005 ETH');expect(topUpWords(gas,'guardian')).toBe('None');
  expect(topUpWords({...gas,package_installed:false},'operator')).toBe('Not set up');
 });
 it('the bar says how many signatures: once, or once per wallet more',()=>{
  expect(rulesSavebarMessage(1,1)).toBe('1 change. You’ll sign once to apply it.');
  expect(rulesSavebarMessage(3,2)).toBe('3 changes. You’ll sign 2 times to apply them.');
 });
});

describe('B9: your edits go on top of the agent’s pending proposal, one signature',()=>{
 const pending={id:'p-agent',origin:'agent_mcp',status:'pending'} as never;
 const agentIv:Interview={...interview,base_fingerprint:'0x'+'b'.repeat(64),fields:interview.fields.map(f=>f.field==='global.caps.per_tx'?{...f,baseline:'7500',suggested_value:'9999'}:f)};
 const mock=()=>orbit({tool:(name,a)=>{if(name!=='propose_global_mandate')return undefined;if(a.answers)return {proposal_id:'p-owner',superseded_proposal:a.based_on_proposal??null};return a.based_on_proposal==='p-agent'?agentIv:interview;}});
 const reads=()=>vi.mocked(consoleCall).mock.calls.filter(([t,a])=>t==='propose_global_mandate'&&!(a as {answers?:unknown}).answers).map(([,a])=>a);
 it('shown rules stay what is signed now; opening a rule reads the proposal, starts from its values, and the submit names it',async()=>{
  mock();const onProposed=vi.fn();await show({pendingProposal:pending,onProposed});
  expect(reads()).toEqual([{}]);
  expect(json()).not.toContain('$7,500');
  await row('a:caps.per_tx');
  expect(reads()).toEqual([{},{based_on_proposal:'p-agent'},{}]);
  // The proposal's stored value, not the agent's draft suggestion.
  expect(input('Most it can put in one action').props.value).toBe('7500');
  expect(json()).toContain('Your agent’s proposed rules are filled in and marked as changes.');
  // Compared with what is signed now (5000), so the agent's change counts before the owner edits anything.
  expect(bar()).toBe('1 change. You’ll sign once to apply it.');
  await act(async()=>input('Most it can put in one action').props.onChange({target:{value:'8000'}}));
  await press('Review and sign');
  const sent=submits()[0];
  expect(sent.based_on_proposal).toBe('p-agent');
  expect(sent.expected_base).toBe(agentIv.base_fingerprint);
  expect(sent.answers['global.caps.per_tx']).toBe('8000');
  expect(onProposed).toHaveBeenCalledWith('p-owner');
 });
 it('without a pending proposal nothing changes: no based_on_proposal, no note',async()=>{
  mock();await show();
  await row('a:caps.per_tx');
  expect(reads()).toEqual([{}]);
  expect(json()).not.toContain('Your agent’s proposed rules');
  await act(async()=>input('Most it can put in one action').props.onChange({target:{value:'8000'}}));
  await press('Review and sign');
  expect(submits()[0]).not.toHaveProperty('based_on_proposal');
 });
 it('a proposal that can’t be read says so, and nothing is sent',async()=>{
  orbit({tool:(name,a)=>name==='propose_global_mandate'&&a.based_on_proposal?Promise.reject(Object.assign(new Error('stale'),{status:400})):undefined});
  await show({pendingProposal:{id:'p-old',origin:'agent_mcp',status:'pending'} as never});
  await row('a:caps.per_tx');
  expect(json()).toContain('We couldn’t read your agent’s proposal just now. Nothing changed.');
  expect(view!.root.findAll(n=>n.type==='input')).toHaveLength(0);
  expect(submits()).toHaveLength(0);
 });
});

describe('B9: the agent’s changes are never hidden (security review)',()=>{
 it('a field only the agent changed is marked as a change, and the signed-now read failing blocks editing',async()=>{
  const agentIv:Interview={...interview,base_fingerprint:'0x'+'c'.repeat(64),fields:interview.fields.map(f=>f.field==='global.cadence.max_actions_per_hour'?{...f,baseline:'40'}:f)};
  let signedFails=false,signedReads=0;
  orbit({tool:(name,a)=>{if(name!=='propose_global_mandate')return undefined;if(a.based_on_proposal)return agentIv;signedReads++;if(signedFails&&signedReads>1)return Promise.reject(new Error('offline'));return interview;}});
  const pending={id:'p-agent',origin:'agent_mcp',status:'pending'} as never;
  await show({pendingProposal:pending});
  await row('a:caps.per_tx');
  expect(bar()).toBe('1 change. You’ll sign once to apply it.');
  // The agent's change shows even though Pace is behind "Show more rules".
  expect(json()).toContain('Actions per hour');expect(json()).toContain('40');
  expect(button('Review and sign')!.props.disabled).toBe(false);
  await act(async()=>view!.unmount());view=undefined;
  signedFails=true;signedReads=0;
  await show({pendingProposal:pending});
  await row('a:caps.per_tx');
  expect(json()).toContain('We couldn’t read your agent’s proposal just now. Nothing changed.');
  expect(view!.root.findAll(n=>n.type==='input')).toHaveLength(0);
 });
});

describe('B9: an agent proposal that is no longer waiting (proposal_not_pending)',()=>{
 const gone=()=>Object.assign(new Error('not pending'),{status:400,body:{error:'x',code:-32602,data:{code:'proposal_not_pending'}}});
 const reads=()=>vi.mocked(consoleCall).mock.calls.filter(([t,a])=>t==='propose_global_mandate'&&!(a as {answers?:unknown}).answers).map(([,a])=>a);
 const pending={id:'p-old',origin:'agent_mcp',status:'pending'} as never;
 it('at the read: editing falls back to the signed rules and says so; the proposal is not asked for again',async()=>{
  orbit({tool:(name,a)=>name==='propose_global_mandate'&&a.based_on_proposal?Promise.reject(gone()):undefined});
  await show({pendingProposal:pending});
  await row('a:caps.per_tx');
  expect(json()).toContain(PROPOSAL_GONE);
  expect(input('Most it can put in one action').props.value).toBe('5000');
  expect(reads().filter(a=>(a as {based_on_proposal?:string}).based_on_proposal)).toHaveLength(1);
 });
 it('at the submit: nothing is proposed, the page says so, and a later submit names no proposal',async()=>{
  const agentIv:Interview={...interview,base_fingerprint:'0x'+'d'.repeat(64)};
  orbit({tool:(name,a)=>{if(name!=='propose_global_mandate')return undefined;if(a.answers)return a.based_on_proposal?Promise.reject(gone()):{proposal_id:'p-new'};return a.based_on_proposal?agentIv:interview;}});
  const onProposed=vi.fn();await show({pendingProposal:pending,onProposed});
  await row('a:caps.per_tx');
  await act(async()=>input('Most it can put in one action').props.onChange({target:{value:'8000'}}));
  await press('Review and sign');
  expect(onProposed).not.toHaveBeenCalled();
  expect(json()).toContain(PROPOSAL_GONE);
  await act(async()=>input('Most it can put in one action').props.onChange({target:{value:'9000'}}));
  await press('Review and sign');
  expect(submits()).toHaveLength(2);
  expect(submits()[1]).not.toHaveProperty('based_on_proposal');
  expect(onProposed).toHaveBeenCalledWith('p-new');
 });
});

describe('Orbit’s own minimum for a rule (interview field `minimum`)',()=>{
 const retrip=(baseline:string|null,minimum:number|null=5):Field=>({...field('circuit_breaker.retrip_escalation_window_s',baseline),minimum});
 it('only a whole number below Orbit’s number is caught, in Orbit’s own words',()=>{
  expect(belowMinimum(retrip('600'),'0')).toBe('Enter at least 5 seconds.');
  expect(belowMinimum(retrip('600'),'4')).toBe('Enter at least 5 seconds.');
  expect(belowMinimum(retrip('600'),'5')).toBeNull();
  expect(belowMinimum(retrip('600'),'60')).toBeNull();
  for(const v of ['none','',' ','4.5','-1','04'])expect(belowMinimum(retrip('600'),v)).toBeNull();
  expect(belowMinimum(retrip('600',null),'0')).toBeNull();
  expect(belowMinimum({field:'global.caps.per_tx'},'0')).toBeNull();
  expect(belowMinimum({field:'global.circuit_breaker.max_window_loss_bps_of_nav',minimum:50},'10')).toBe('Enter at least 0.5%.');
 });
 it('a waiting time below Orbit’s minimum is marked on its row and blocks Review; a fix unblocks it',async()=>{
  const iv:Interview={...interview,fields:[...interview.fields,retrip('600')]};
  orbit({iv,tool:(name,a)=>name==='propose_global_mandate'&&a.answers?{proposal_id:'p-9'}:undefined});
  const onProposed=vi.fn();await show({onProposed});
  await showMore('all');await row('a:circuit_breaker.retrip_escalation_window_s');
  const field=()=>view!.root.findAll(n=>n.type==='input'&&String(n.props['aria-label']).startsWith('Waits for you if it stops again within'))[0];
  await act(async()=>field().props.onChange({target:{value:'0'}}));
  expect(json()).toContain('Enter at least 5 seconds.');
  expect(button('Review and sign')!.props.disabled).toBe(true);
  expect(field().props['aria-label']).toBe('Waits for you if it stops again within, in minutes');
  await act(async()=>field().props.onChange({target:{value:'1'}}));
  expect(json()).not.toContain('Enter at least');
  expect(button('Review and sign')!.props.disabled).toBe(false);
  await press('Review and sign');
  expect(submits()[0].answers['global.circuit_breaker.retrip_escalation_window_s']).toBe('60');
  expect(onProposed).toHaveBeenCalledWith('p-9');
 });
});

describe('a value Orbit wants below another row (interview field `must_be_below`)',()=>{
 const pair=(k:string,below:string|null,baseline:string|null='1'):Field=>({...field(k,baseline),must_be_below:below});
 const fields=[pair('caps.per_tx',null,'500'),pair('caps.daily_deployment',null,'2000'),pair('review.above_per_tx','global.caps.per_tx','100'),pair('review.above_daily','global.caps.daily_deployment','400'),pair('staleness.l1_after_s','global.staleness.l2_after_s','3600'),pair('staleness.l2_after_s',null,'7200')];
 const vals=(o:Record<string,string>)=>Object.fromEntries(Object.entries(o).map(([k,v])=>[`global.${k}`,v]));
 it('equal or higher is caught, in the owner’s words for the other row',()=>{
  expect(notBelowPair(fields[2],vals({'caps.per_tx':'500','review.above_per_tx':'500'}),fields)).toBe('Enter less than $500 (your limit per transaction).');
  expect(notBelowPair(fields[2],vals({'caps.per_tx':'500','review.above_per_tx':'800'}),fields)).toBe('Enter less than $500 (your limit per transaction).');
  expect(notBelowPair(fields[3],vals({'caps.daily_deployment':'2000','review.above_daily':'2000'}),fields)).toBe('Enter less than $2,000 (your limit per day).');
  expect(notBelowPair(fields[4],vals({'staleness.l1_after_s':'7200','staleness.l2_after_s':'7200'}),fields)).toBe('Enter less than 2 hours (the age of the second price).');
 });
 it('below, unpaired, or not a number on either side is left alone',()=>{
  expect(notBelowPair(fields[2],vals({'caps.per_tx':'500','review.above_per_tx':'499.99'}),fields)).toBeNull();
  expect(notBelowPair(fields[0],vals({'caps.per_tx':'5000000'}),fields)).toBeNull();
  expect(notBelowPair(fields[2],vals({'caps.per_tx':'none','review.above_per_tx':'800'}),fields)).toBeNull();
  expect(notBelowPair(fields[2],vals({'caps.per_tx':'500','review.above_per_tx':''}),fields)).toBeNull();
  // The other row not edited: its saved value counts.
  expect(notBelowPair(fields[2],vals({'review.above_per_tx':'600'}),fields)).toBe('Enter less than $500 (your limit per transaction).');
 });
});

describe('each recipient’s limits, in the owner’s words (`/api/owner/recipients`)',()=>{
 const general={per_transfer:'500',per_day:'2000',unit:'accounting' as const};
 const usd=(amount:string|null,kind:'enforced'|'general'|'none'='enforced')=>({amount,unit:'accounting' as const,kind});
 it('a wallet with its own limits names the token and both amounts',()=>{
  expect(recipientWords({source:'transfer_destination',per_transfer:usd('200'),per_day:usd('400')},general,'USDC')).toBe('USDC · $200 per transfer, $400 per day');
  expect(recipientWords({source:'transfer_destination',per_transfer:usd('200'),per_day:usd('2000','general')},general,'USDC')).toBe('USDC · $200 per transfer, $2,000 per day');
 });
 it('with no token wallets, the fee top-ups come first and the line says no other wallet',async()=>{
  const iv:Interview={...interview,fields:interview.fields.map(f=>f.field==='global.caps.per_target'||f.field==='global.caps.per_target_daily'?{...f,baseline:'none'}:f)};
  orbit({iv,tool:name=>name==='get_erc20_allowlist'?{chain:base.chain,safe:base.safe,safe_address:base.address,active:{status:'active',permissions:[]},token_symbols:{},known_tokens:[],draft:{entries:[],revision:'r',skipped:false,safe_address:base.address},confirmed:true,diff:{added:[],removed:[]}}:undefined});
  const eth=(role:'operator'|'guardian',amount:string)=>({address:'0x'+(role==='operator'?'5':'6').repeat(40),label:null,role,source:'gas_top_up' as const,token:null,symbol:'ETH',per_transfer:{amount,unit:'native' as const,kind:'enforced' as const},per_day:null});
  vi.mocked(getRecipients).mockResolvedValueOnce({safe:base.safe,network:'base',general:{per_transfer:null,per_day:null,unit:'accounting'},recipients:[eth('guardian','0.00025'),eth('operator','0.0005')],gas_top_up:'confirmed'});
  await show();
  const text=json();
  expect(text).toContain('Your protection wallet');
  expect(text).toContain('Your agent can’t send tokens to any other wallet.');
  expect(text).not.toContain('to any wallet.');
  expect(text.indexOf('Your agent’s wallet')).toBeLessThan(text.indexOf('any other wallet'));
 });
 it('no limit of its own, refused, and the fee top-up each get their own sentence',()=>{
  expect(recipientWords({source:'transfer_destination',per_transfer:usd('500','general'),per_day:usd('2000','general')},general,'USDC')).toBe('No limit of its own, so your general limits apply: $500 per transfer, $2,000 per day.');
  expect(recipientWords({source:'transfer_destination',per_transfer:usd('0.00'),per_day:usd('2000','general'),refused:'no_cap'},general,'USDC')).toBe('Your agent can’t send here. It has no limit set.');
  expect(recipientWords({source:'gas_top_up',symbol:'ETH',per_transfer:{amount:'0.01',unit:'native',kind:'enforced'},per_day:null},general,null)).toBe('Network-fee top-ups · up to 0.01 ETH each');
 });
});

describe('Rules opened on one limit (#336)',()=>{
 const isOpen=(id:string)=>view!.root.findAll(n=>n.props?.['data-row']===id&&n.props.className==='v-r open').length===1;
 it('opens a main limit, ready to edit',async()=>{
  orbit();await show({focusRule:'caps.per_tx'});
  expect(isOpen('a:caps.per_tx')).toBe(true);
 });
 it('shows and opens a limit that sits under Show more',async()=>{
  orbit();await show({focusRule:'cadence.max_actions_per_hour'});
  expect(isOpen('a:cadence.max_actions_per_hour')).toBe(true);
 });
 it('opens a transfer limit in the wallet part',async()=>{
  orbit();await show({focusRule:'caps.per_target'});
  expect(isOpen('a:caps.per_target')).toBe(true);
 });
 it('opens Perp markets on the wallet that trades perps',async()=>{
  orbit();await show({scopes:ALL,focusRule:'perp-markets'});
  expect(isOpen('n:markets')).toBe(true);
 });
 it('opening a limit sends nothing',async()=>{
  orbit();await show({focusRule:'caps.per_tx'});
  expect(submits()).toEqual([]);
 });
});
