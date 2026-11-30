import {afterEach,describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall,getModuleSettings,type SafeSettings} from '../api';
import type {Field,Interview} from './MandatePanel';
import {AgentRulesView,AgentRules,PROPOSAL_GONE} from './AgentRules';
import {OnchainLimits,OnchainLimitsView,topUpWords,type NetworkReads} from './OnchainLimits';
import {isWaitChoice} from '../components/WaitChoice';
import {RulesPage,agentProposal} from './RulesPage';
import {SettingsPage,YourSafes,YourWalletsView,ProtectionRows,settingsSubOf,SETTINGS_SUBS} from './SettingsPage';
import {agentSavebarMessage,belowMinimum,changedFields,onchainSavebarMessage,recipients,ruleValue,changedCells} from './rulesModel';
import {parseOwnerNavigation,serializeOwnerNavigation,type OwnerRoute,type SafeScope} from './ownerNavigation';
import {scopedRoute,sidebarItemOf} from './sidebarModel';
import type {ControlSnapshot} from './OnchainControlsPanel';
import type {GasStatus} from '../wizard/GasTopUp';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getModuleSettings:vi.fn(()=>new Promise(()=>{})),getPlanLayout:vi.fn(()=>new Promise(()=>{}))}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.mocked(consoleCall).mockReset();});
const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/\s+/g,' ');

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

describe('Agent rules',()=>{
 it('shows every card from the real read, with help tips and full linked recipient addresses',()=>{
  const html=renderToStaticMarkup(<AgentRulesView interview={interview} values={values} editing={false} onChange={()=>{}} chain="base" names={{[recipient]:'Cold wallet'}}/>);
  for(const t of ['Spending','Losses','Asking you first','Pace','Old prices','Risk','Sending tokens','Most it can put in one action','$5,000','Waits for your approval','3%','Cold wallet','Up to $10,000 per transfer, $20,000 per day','Other rules','Automatic renewal'])expect(html).toContain(t);
  expect(html).toContain(`>${recipient}<`);expect(html).toContain('basescan');
  expect(html).toContain('class="v-tip"');expect(html).toContain('role="tooltip"');
  expect(text(html)).not.toMatch(/global\.|caps\./);expect(html).not.toMatch(/<input|<select/);
 });
 it('edits in place with selects for choices',()=>{
  const html=renderToStaticMarkup(<AgentRulesView interview={interview} values={values} editing onChange={()=>{}}/>);
  expect(html).toContain('aria-label="How it asks"');expect(html).toMatch(/<select[^>]*aria-label="How it asks"/);
  expect(html).toMatch(/<input[^>]*aria-label="Most it can put in one action"/);
 });
 it('submits the full answer set with the base, then opens the existing review',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>tool==='propose_global_mandate'?((args as {answers?:unknown}).answers?{proposal_id:'p-1'}:interview):{targets:[]} as never);
  const onProposed=vi.fn();
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={onProposed} safe="base-safe"/>);});
  const input=view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Most it can put in one action')[0];
  await act(async()=>input.props.onChange({target:{value:'7500'}}));
  const bar=view!.root.findAll(n=>n.props.className==='v-savebar-text')[0];
  expect(bar.children.join('')).toBe("1 change. You'll sign once to apply them.");
  const sign=view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!;
  await act(async()=>sign.props.onClick());
  const call=vi.mocked(consoleCall).mock.calls.find(([,a])=>!!(a as {answers?:unknown}).answers)!;
  const sent=call[1] as {answers:Record<string,string>;expected_base:string};
  expect(sent.expected_base).toBe(interview.base_fingerprint);
  expect(Object.keys(sent.answers)).toHaveLength(interview.fields.length);
  expect(sent.answers['global.caps.per_tx']).toBe('7500');
  expect(onProposed).toHaveBeenCalledWith('p-1');
 });
});

describe('Agent rules edit in the units shown (review I2)',()=>{
 it('a loss limit is typed in percent and a waiting time with its unit; the answers go out as basis points and seconds',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>tool==='propose_global_mandate'?((args as {answers?:unknown}).answers?{proposal_id:'p-2'}:interview):{targets:[]} as never);
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={()=>{}} safe="base-safe"/>);});
  const loss=view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Pause when losses in one window reach, in percent')[0];
  expect(loss.props.value).toBe('3');
  const wait=view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='How long a request waits, in hours')[0];
  expect(wait.props.value).toBe('1');
  await act(async()=>loss.props.onChange({target:{value:'2.5'}}));
  await act(async()=>wait.props.onChange({target:{value:'5'}}));
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!.props.onClick());
  const sent=(vi.mocked(consoleCall).mock.calls.find(([,a])=>!!(a as {answers?:unknown}).answers)![1] as {answers:Record<string,string>}).answers;
  expect(sent['global.circuit_breaker.max_window_loss_bps_of_nav']).toBe('250');
  expect(sent['global.review.window_s']).toBe('18000');
 });
 it('a value that can’t be used says why in plain words and blocks Review',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(tool:string)=>tool==='propose_global_mandate'?interview:{targets:[]} as never);
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={()=>{}} safe="base-safe"/>);});
  const loss=view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Pause when losses in one window reach, in percent')[0];
  await act(async()=>loss.props.onChange({target:{value:'150'}}));
  const json=JSON.stringify(view!.toJSON());
  expect(json).toContain('Enter a percentage from 0 to 100, with up to 2 decimals.');
  expect(json).toContain('Fix the values marked in red first.');
  expect(view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!.props.disabled).toBe(true);
  expect(json).not.toMatch(/uint|basis points|[0-9] ?bps/);
 });
});

describe('Rules page',()=>{
 const props={scopes:[base,eth],safes:[],onTab:()=>{},onOpenProposal:()=>{},onProposed:()=>{},onOpen:()=>{},onStaged:()=>{}};
 it('has two tabs, each with its own intro and edit button',async()=>{
  vi.mocked(consoleCall).mockReturnValue(new Promise(()=>{}) as never);
  const onTab=vi.fn();
  await act(async()=>{view=create(<RulesPage {...props} tab="agent" onTab={onTab}/>);});
  const html=JSON.stringify(view!.toJSON());
  for(const t of ['Agent rules','On-chain limits','Edit rules','Orbit checks these before every action, on all your wallets. You change them with one signature.'])expect(html).toContain(t);
  await act(async()=>view!.root.findAll(n=>n.type==='button'&&n.props['data-seg-option']==='onchain')[0].props.onClick());
  expect(onTab).toHaveBeenCalledWith('onchain');
  await act(async()=>view!.update(<RulesPage {...props} tab="onchain" onTab={onTab}/>));
  const onchain=JSON.stringify(view!.toJSON());
  expect(onchain).toContain('Edit limits');expect(onchain).toContain('Changing them takes one transaction in your Safe app per network.');
 });
 it('says when your agent proposed new rules, and links to the existing review',async()=>{
  vi.mocked(consoleCall).mockReturnValue(new Promise(()=>{}) as never);
  const proposal={id:'prop-1',origin:'agent_mcp',status:'pending'} as never;
  expect(agentProposal([proposal])).toBe(proposal);expect(agentProposal([{id:'x',origin:'owner_console',status:'pending'} as never])).toBeNull();
  const open=vi.fn();
  await act(async()=>{view=create(<RulesPage {...props} tab="agent" pendingProposal={proposal} onOpenProposal={open}/>);});
  expect(JSON.stringify(view!.toJSON())).toContain('Your agent proposed new rules. Nothing changes until you sign.');
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!.props.onClick());
  expect(open).toHaveBeenCalledWith('prop-1');
 });
 it('the On-chain limits tab is its own address, and switching Safes keeps it',()=>{
  const route:OwnerRoute={page:'rules',section:'onchain',scope:base};
  expect(parseOwnerNavigation(serializeOwnerNavigation(route))).toEqual({kind:'route',route});
  expect(scopedRoute(route,eth)).toEqual({page:'rules',section:'onchain',scope:eth});
  expect(sidebarItemOf(route)).toBe('rules');
 });
});

const snapshot=(scope:SafeScope,swap:string):ControlSnapshot=>({machine:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe:scope.address,module:'0x'+'3'.repeat(40),block:1,inventory_complete:true,inventory_note:'',
 state:{root:'0x',mode:2,accounting_currency:'0x'+'0'.repeat(40),feeds:{},feed_thresholds_seconds:{},swappers:{},module_code_hash:'0x',owners:[],threshold:'1',
  controls:{values:{swap_loss_bps:swap,position_increase_loss_bps:'50',position_decrease_loss_bps:'100',swap_cooldown_seconds:'30',instruction_cooldown_seconds:'30',bridge_cooldown_seconds:'0'},bridge_loss_bps:{},bridge_recipients:[{destination_chain_id:'1',recipient:eth.address,allowed:true}]}}});
const gas={package_installed:true,operator_address:'0x'+'5'.repeat(40),guardian_address:'0x'+'6'.repeat(40),draft:{values:{unit:'ETH'}},active_permission:{status:'permission_available',permissions:[{action:'a',recipient:'0x'+'5'.repeat(40),amount_base_units:'500000000000000'}]}} as unknown as GasStatus;
const okReads=(scope:SafeScope,swap:string):NetworkReads=>({module:{state:'ok',value:snapshot(scope,swap)},gas:{state:'ok',value:gas},
 erc20:{state:'ok',value:{chain:scope.chain,active:{status:'active',permissions:[{token_address:'0x'+'7'.repeat(40),recipient}]},token_symbols:{['0x'+'7'.repeat(40)]:'USDC'},known_tokens:[{token_address:'0x'+'7'.repeat(40),symbol:'USDC'}],draft:{entries:[],revision:'r',skipped:false},confirmed:true,diff:{added:[],removed:[]}} as never},
 perps:{state:'ok',value:{active:{markets:[{label:'BTC'}]}}}});

describe('On-chain limits',()=>{
 it('one column per network, aligned, in plain units',()=>{
  const html=renderToStaticMarkup(<OnchainLimitsView scopes={[base,eth]} reads={{'base-safe':okReads(base,'50'),'mainnet-safe':okReads(eth,'30')}} modules={{'base-safe':'0x'+'3'.repeat(40)}} editing={false} draft={{}} onDraft={()=>{}} onRetry={()=>{}}/>);
  for(const t of ['Price protection','Waiting times','Fee top-ups','Token transfers','Moving between networks','0.5%','0.3%','30 seconds','0.0005 ETH','USDC','Your Ethereum wallet',recipient])expect(html).toContain(t);
  // Base and Ethereum have no perps, so no Perp markets card (perpTabHidden.test.tsx).
  expect(html).not.toContain('Perp markets');
  expect(html).toContain('v-netcols');expect((html.match(/<col\b/g)??[]).length).toBeGreaterThan(0);
 });
 it('one failing network gets its own error cell with a retry; the others still show',async()=>{
  const onRetry=vi.fn();
  await act(async()=>{view=create(<OnchainLimitsView scopes={[base,eth]} reads={{'base-safe':{...okReads(base,'50'),module:{state:'error'}},'mainnet-safe':okReads(eth,'30')}} modules={{}} editing={false} draft={{}} onDraft={()=>{}} onRetry={onRetry}/>);});
  const json=JSON.stringify(view!.toJSON());
  expect(json).toContain('Couldn’t read ');expect(json).toContain('Base');expect(json).toContain('0.3%');
  const retry=view!.root.findAllByType('button').find(b=>b.children.join('')==='Try again')!;
  await act(async()=>retry.props.onClick());expect(onRetry).toHaveBeenCalledWith('base-safe');
 });
 it('a waiting time is one of Orbit’s four choices; 0 is never offered; an unset or other current value shows as it is (review N7)',async()=>{
  const onDraft=vi.fn();
  // okReads: swap and instruction waits are 30 s; the bridge wait is 0 (never set).
  await act(async()=>{view=create(<OnchainLimitsView scopes={[base]} reads={{'base-safe':okReads(base,'50')}} modules={{}} editing draft={{}} onDraft={onDraft} onRetry={()=>{}}/>);});
  const picks=view!.root.findAll(n=>n.type==='select');
  expect(picks).toHaveLength(3);
  const opts=(p:typeof picks[number])=>p.findAll(n=>n.type==='option').map(o=>[o.props.value,o.children.join('')]);
  const swap=picks.find(p=>p.props['aria-label']==='Waiting times: between swaps on Base')!;
  expect(opts(swap)).toEqual([['30','30 seconds'],['120','2 minutes'],['600','10 minutes'],['1800','30 minutes']]);
  const bridge=picks.find(p=>p.props['aria-label']==='Waiting times: between moves to another network on Base')!;
  expect(bridge.props.value).toBe('0');
  expect(opts(bridge)).toEqual([['0','Not set yet'],['30','30 seconds'],['120','2 minutes'],['600','10 minutes'],['1800','30 minutes']]);
  await act(async()=>swap.props.onChange({target:{value:'600'}}));
  expect(onDraft).toHaveBeenCalledWith('swap_cooldown_seconds@base-safe',{wire:'600'});
  expect(isWaitChoice('600')).toBe(true);
  for(const w of ['0','60','86400','','1e3'])expect(isWaitChoice(w)).toBe(false);
 });
 it('an off-list current wait (90 s) shows as it is, keeping it is no change, and Review refuses an off-list draft',async()=>{
  const odd=(scope:SafeScope):NetworkReads=>{const r=okReads(scope,'50');const v=(r.module as {state:'ok';value:ControlSnapshot}).value;v.state.controls!.values.instruction_cooldown_seconds='90';return r;};
  await act(async()=>{view=create(<OnchainLimitsView scopes={[base]} reads={{'base-safe':odd(base)}} modules={{}} editing draft={{}} onDraft={vi.fn()} onRetry={()=>{}}/>);});
  const pick=view!.root.findAll(n=>n.type==='select').find(p=>p.props['aria-label']==='Waiting times: between repeats of the same action on Base')!;
  expect(pick.props.value).toBe('90');
  expect(pick.findAll(n=>n.type==='option').map(o=>o.children.join(''))).toEqual(['90 seconds','30 seconds','2 minutes','10 minutes','30 minutes']);
  expect(changedCells({'instruction_cooldown_seconds@base-safe':'90'},()=> '90')).toEqual([]);
  await act(async()=>view!.unmount());
  // The stateful editor: a draft outside the four never reaches the Safe's pending changes.
  vi.mocked(getModuleSettings).mockResolvedValue({machine:'base-safe',snapshot:odd(base).module.state==='ok'?(odd(base).module as {value:ControlSnapshot}).value:null} as never);
  vi.mocked(consoleCall).mockReturnValue(new Promise(()=>{}) as never);
  const stage=vi.fn(async()=>{});
  await act(async()=>{view=create(<OnchainLimits scopes={[base]} modules={{'base-safe':'0x'+'3'.repeat(40)}} editing onEditDone={vi.fn()} onStaged={vi.fn()} stage={stage}/>);});
  const live=view!.root.findAll(n=>n.type==='select').find(p=>p.props['aria-label']==='Waiting times: between repeats of the same action on Base')!;
  await act(async()=>live.props.onChange({target:{value:'60'}}));
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Review')!.props.onClick());
  expect(stage).not.toHaveBeenCalled();
  expect(JSON.stringify(view!.toJSON())).toContain('This value can’t be used here.');
  for(const w of ['030','30.0',' 30','+30'])expect(isWaitChoice(w)).toBe(false);
 });
 it('edits cells and offers the existing editors for the rest',async()=>{
  const onDraft=vi.fn(),onChange=vi.fn();
  await act(async()=>{view=create(<OnchainLimitsView scopes={[base,eth]} reads={{'base-safe':okReads(base,'50'),'mainnet-safe':okReads(eth,'30')}} modules={{}} editing draft={{'swap_loss_bps@base-safe':'40'}} onDraft={onDraft} onRetry={()=>{}} onChange={onChange}/>);});
  const inputs=view!.root.findAll(n=>n.type==='input');expect(inputs).toHaveLength(6); // the waits are a choice of four, not typed
  // Edited in the units shown: 50 bps is typed as 0.5 %, saved as basis points underneath.
  const cell=inputs.find(i=>i.props['aria-label']==='Price protection: on a swap on Base, in percent')!;
  expect(cell.props.value).toBe('0.4'); // the draft (40 bps) is what Review submits, so it is what shows
  await act(async()=>cell.props.onChange({target:{value:'0.45'}}));expect(onDraft).toHaveBeenCalledWith('swap_loss_bps@base-safe',{wire:'45'});
  await act(async()=>cell.props.onChange({target:{value:'0.455'}}));expect(onDraft).toHaveBeenLastCalledWith('swap_loss_bps@base-safe',{error:'Enter a percentage from 0 to 100, with up to 2 decimals.'});
  // What the owner sees (text and labels): no raw units, type names or module wording.
  const seen=view!.root.findAll(()=>true).flatMap(n=>[...n.children.filter((c):c is string=>typeof c==='string'),...(typeof n.props['aria-label']==='string'?[n.props['aria-label'] as string]:[])]).join(' | ');
  for(const raw of [/\bbps\b/,/basis points/i,/uint/i,/\bmodule\b/i,/\d s\b/])expect(seen).not.toMatch(raw);
  expect(seen).toContain('%');
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Change on Ethereum')!.props.onClick());
  expect(onChange).toHaveBeenCalledWith('gas-top-ups',eth);
 });
 it('names fee top-ups by the wallet they pay',()=>{
  expect(topUpWords(gas,'operator')).toBe('0.0005 ETH');expect(topUpWords(gas,'guardian')).toBe('None');
  expect(topUpWords({...gas,package_installed:false},'operator')).toBe('Not set up');
 });
});

const settingsValue=(record:SafeSettings['owners_record']):SafeSettings=>(({machine:'base-safe',kit_version:'0.1.5',chain:'base',chain_id:8453,safe:base.address,module:'0x'+'3'.repeat(40),safe_url:null,explorer_url:null,settings_url:null,native_symbol:'ETH',observed_at:'2026-11-05T00:00:00Z',
 onchain:{block:1,owners:{status:'observed',value:['0x'+'a'.repeat(40),'0x'+'b'.repeat(40)]},threshold:{status:'observed',value:2},module_enabled:{status:'observed',value:true},operator:{} as never,guardian:{} as never},
 queried_delegator:null,proposers:{} as never,proposer_owner_check:'current_owners_verified',owners_record:record}) as unknown as SafeSettings);

describe('Settings',()=>{
 it('every Settings item has one section; old routes keep landing',()=>{
  expect(SETTINGS_SUBS.map(s=>s.label)).toEqual(['Wallets','Protection','Recovery','Connections','About Orbit']);
  expect(settingsSubOf('owners-networks')).toBe('safes');expect(settingsSubOf('add-network')).toBe('safes');
  expect(settingsSubOf('watchdog')).toBe('protection');expect(settingsSubOf('api-key')).toBe('connections');expect(settingsSubOf('feeds-swappers')).toBe('connections');
  expect(settingsSubOf('orbit-version')).toBe('about');expect(settingsSubOf(undefined)).toBe('safes');
 });
 it('your Safes and your wallets, in your words',()=>{
  const html=renderToStaticMarkup(<><YourSafes safes={[{name:'base-safe',chain:'base',safe:base.address,module:'0x'+'3'.repeat(40),default_context:true}]} onAddNetwork={()=>{}}/><YourWalletsView value={settingsValue('confirmed')} onRefresh={()=>{}}/></>);
  for(const t of ['Your wallets','Each one is a Safe smart wallet that you control.','Add a network',base.address,'Your approval keys','Every change needs 2 of your 2 approval keys.','Approval key 1','Confirmed','0x'+'a'.repeat(40)])expect(html).toContain(t);
  expect(text(html)).not.toMatch(/owner|co-owner/i);
 });
 it('protection per Safe, with Turn on where it is off',async()=>{
  const onOpen=vi.fn();
  await act(async()=>{view=create(<ProtectionRows scopes={[base,eth]} states={{'base-safe':'off','mainnet-safe':'on'}} onOpen={onOpen}/>);});
  const json=JSON.stringify(view!.toJSON());expect(json).toContain('Watching');expect(json).toContain('Off');
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Turn on')!.props.onClick());
  expect(onOpen).toHaveBeenCalledWith(base);
  expect(text(json)).not.toMatch(/owner/i);
 });
 it('the subnav opens each section on its own route',async()=>{
  vi.mocked(consoleCall).mockReturnValue(new Promise(()=>{}) as never);
  const onOpen=vi.fn();
  await act(async()=>{view=create(<SettingsPage item="recovery" safes={[]} scopes={[]} panel={<p>Recovery panel</p>} onOpen={onOpen} onRules={()=>{}}/>);});
  const json=JSON.stringify(view!.toJSON());expect(json).toContain('Recovery panel');expect(json).toContain('Recovery backup');
  const nav=view!.root.findAll(n=>n.type==='button'&&n.props['aria-current']==='page');expect(nav.map(n=>n.children.join(''))).toEqual(['Recovery']);
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Connections')!.props.onClick());
  expect(onOpen).toHaveBeenCalledWith('endpoints');
 });
});

describe('B9: your edits go on top of the agent’s pending proposal, one signature',()=>{
 const agentIv:Interview={...interview,base_fingerprint:'0x'+'b'.repeat(64),fields:interview.fields.map(f=>f.field==='global.caps.per_tx'?{...f,baseline:'7500',suggested_value:'9999'}:f)};
 const mock=()=>vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>{
  const a=(args??{}) as {answers?:unknown;based_on_proposal?:string};
  if(tool!=='propose_global_mandate')return {targets:[]} as never;
  if(a.answers)return {proposal_id:'p-owner',superseded_proposal:a.based_on_proposal??null} as never;
  return (a.based_on_proposal==='p-agent'?agentIv:interview) as never;
 });
 const reads=()=>vi.mocked(consoleCall).mock.calls.filter(([t,a])=>t==='propose_global_mandate'&&!(a as {answers?:unknown}).answers).map(([,a])=>a);
 it('shown rules stay what is signed now; editing reads the proposal, starts from its values, and the submit names it',async()=>{
  mock();const onProposed=vi.fn();
  await act(async()=>{view=create(<AgentRules editing={false} onEditDone={()=>{}} onProposed={onProposed} safe="base-safe" basedOn="p-agent"/>);});
  expect(reads()).toEqual([{}]);
  expect(JSON.stringify(view!.toJSON())).not.toContain('$7,500');
  await act(async()=>view!.update(<AgentRules editing onEditDone={()=>{}} onProposed={onProposed} safe="base-safe" basedOn="p-agent"/>));
  expect(reads()).toEqual([{},{based_on_proposal:'p-agent'},{}]);
  const input=view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Most it can put in one action')[0];
  // The proposal's stored value, not the agent's draft suggestion.
  expect(input.props.value).toBe('7500');
  expect(JSON.stringify(view!.toJSON())).toContain('Your agent’s proposed rules are filled in and marked as changes.');
  // Compared with what is signed now (5000), so the agent's change counts before the owner edits anything.
  const bar=()=>view!.root.findAll(n=>n.props.className==='v-savebar-text')[0].children.join('');
  expect(bar()).toBe("1 change. You'll sign once to apply them.");
  await act(async()=>input.props.onChange({target:{value:'8000'}}));
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!.props.onClick());
  const sent=vi.mocked(consoleCall).mock.calls.find(([,a])=>!!(a as {answers?:unknown}).answers)![1] as {answers:Record<string,string>;expected_base:string;based_on_proposal:string};
  expect(sent.based_on_proposal).toBe('p-agent');
  expect(sent.expected_base).toBe(agentIv.base_fingerprint);
  expect(sent.answers['global.caps.per_tx']).toBe('8000');
  expect(onProposed).toHaveBeenCalledWith('p-owner');
 });
 it('without a pending proposal nothing changes: no based_on_proposal, no note',async()=>{
  mock();
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={()=>{}} safe="base-safe"/>);});
  expect(reads()).toEqual([{}]);
  expect(JSON.stringify(view!.toJSON())).not.toContain('Your agent’s proposed rules');
  const input=view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Most it can put in one action')[0];
  await act(async()=>input.props.onChange({target:{value:'8000'}}));
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!.props.onClick());
  const sent=vi.mocked(consoleCall).mock.calls.find(([,a])=>!!(a as {answers?:unknown}).answers)![1] as Record<string,unknown>;
  expect(sent).not.toHaveProperty('based_on_proposal');
 });
 it('a proposal that can’t be read says so, and nothing is sent',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>{if(tool==='propose_global_mandate'&&(args as {based_on_proposal?:string}).based_on_proposal)throw Object.assign(new Error('stale'),{status:400});return (tool==='propose_global_mandate'?interview:{targets:[]}) as never;});
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={()=>{}} safe="base-safe" basedOn="p-old"/>);});
  expect(JSON.stringify(view!.toJSON())).toContain('We couldn’t read your agent’s proposal just now. Nothing changed.');
  expect(view!.root.findAll(n=>n.type==='input')).toHaveLength(0);
  expect(vi.mocked(consoleCall).mock.calls.some(([,a])=>!!(a as {answers?:unknown}).answers)).toBe(false);
 });
});

describe('B9: the agent’s changes are never hidden (security review)',()=>{
 it('a field only the agent changed is marked as a change, and the signed-now read failing blocks editing',async()=>{
  const agentIv:Interview={...interview,base_fingerprint:'0x'+'c'.repeat(64),fields:interview.fields.map(f=>f.field==='global.cadence.max_actions_per_hour'?{...f,baseline:'40'}:f)};
  let signedFails=false;
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>{const a=(args??{}) as {based_on_proposal?:string};if(tool!=='propose_global_mandate')return {targets:[]} as never;if(a.based_on_proposal)return agentIv as never;if(signedFails)throw new Error('offline');return interview as never;});
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={()=>{}} safe="base-safe" basedOn="p-agent"/>);});
  const bar=view!.root.findAll(n=>n.props.className==='v-savebar-text')[0].children.join('');
  expect(bar).toBe("1 change. You'll sign once to apply them.");
  expect(view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!.props.disabled).toBe(false);
  await act(async()=>view!.unmount());
  signedFails=true;
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={()=>{}} safe="base-safe" basedOn="p-agent"/>);});
  expect(JSON.stringify(view!.toJSON())).toContain('We couldn’t read your agent’s proposal just now. Nothing changed.');
  expect(view!.root.findAll(n=>n.type==='input')).toHaveLength(0);
 });
});

describe('B9: an agent proposal that is no longer waiting (proposal_not_pending)',()=>{
 const gone=()=>Object.assign(new Error('not pending'),{status:400,body:{error:'x',code:-32602,data:{code:'proposal_not_pending'}}});
 const reads=()=>vi.mocked(consoleCall).mock.calls.filter(([t,a])=>t==='propose_global_mandate'&&!(a as {answers?:unknown}).answers).map(([,a])=>a);
 it('at the read: editing falls back to the signed rules and says so; the proposal is not asked for again',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>{if(tool!=='propose_global_mandate')return {targets:[]} as never;if((args as {based_on_proposal?:string}).based_on_proposal)throw gone();return interview as never;});
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={()=>{}} safe="base-safe" basedOn="p-old"/>);});
  expect(JSON.stringify(view!.toJSON())).toContain(PROPOSAL_GONE);
  expect(view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Most it can put in one action')[0].props.value).toBe('5000');
  expect(reads().filter(a=>(a as {based_on_proposal?:string}).based_on_proposal)).toHaveLength(1);
 });
 it('at the submit: nothing is proposed, the page says so, and a later submit names no proposal',async()=>{
  const agentIv:Interview={...interview,base_fingerprint:'0x'+'d'.repeat(64)};
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>{
   const a=(args??{}) as {answers?:unknown;based_on_proposal?:string};
   if(tool!=='propose_global_mandate')return {targets:[]} as never;
   if(a.answers){if(a.based_on_proposal)throw gone();return {proposal_id:'p-new'} as never;}
   return (a.based_on_proposal?agentIv:interview) as never;
  });
  const onProposed=vi.fn();
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={onProposed} safe="base-safe" basedOn="p-old"/>);});
  const input=()=>view!.root.findAll(n=>n.type==='input'&&n.props['aria-label']==='Most it can put in one action')[0];
  const sign=()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!;
  await act(async()=>input().props.onChange({target:{value:'8000'}}));
  await act(async()=>sign().props.onClick());
  expect(onProposed).not.toHaveBeenCalled();
  expect(JSON.stringify(view!.toJSON())).toContain(PROPOSAL_GONE);
  await act(async()=>input().props.onChange({target:{value:'9000'}}));
  await act(async()=>sign().props.onClick());
  const submits=vi.mocked(consoleCall).mock.calls.filter(([,a])=>!!(a as {answers?:unknown}).answers).map(([,a])=>a as Record<string,unknown>);
  expect(submits).toHaveLength(2);
  expect(submits[1]).not.toHaveProperty('based_on_proposal');
  expect(onProposed).toHaveBeenCalledWith('p-new');
 });
});

describe('Orbit’s own minimum for a rule (#306, interview field `minimum`)',()=>{
 const retrip=(baseline:string|null,minimum:number|null=5):Field=>({...field('circuit_breaker.retrip_escalation_window_s',baseline),minimum});
 it('only a whole number below Orbit’s number is caught, in Orbit’s own words',()=>{
  expect(belowMinimum(retrip('600'),'0')).toBe('Enter at least 5 seconds.');
  expect(belowMinimum(retrip('600'),'4')).toBe('Enter at least 5 seconds.');
  expect(belowMinimum(retrip('600'),'5')).toBeNull();
  expect(belowMinimum(retrip('600'),'60')).toBeNull();
  // Words, empties and malformed numbers are Orbit's to answer; no minimum means no check.
  for(const v of ['none','',' ','4.5','-1','04'])expect(belowMinimum(retrip('600'),v)).toBeNull();
  expect(belowMinimum(retrip('600',null),'0')).toBeNull();
  expect(belowMinimum({field:'global.caps.per_tx'},'0')).toBeNull();
  // The unit is the field's: a percentage field's minimum reads as a percentage.
  expect(belowMinimum({field:'global.circuit_breaker.max_window_loss_bps_of_nav',minimum:50},'10')).toBe('Enter at least 0.5%.');
 });
 it('Agent rules: a waiting time below Orbit’s minimum is marked on its row and blocks Review; a fix unblocks it',async()=>{
  const iv:Interview={...interview,fields:[...interview.fields,retrip('600')]};
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>tool==='propose_global_mandate'?((args as {answers?:unknown}).answers?{proposal_id:'p-9'}:iv):{targets:[]} as never);
  const onProposed=vi.fn();
  await act(async()=>{view=create(<AgentRules editing onEditDone={()=>{}} onProposed={onProposed} safe="base-safe"/>);});
  const input=()=>view!.root.findAll(n=>n.type==='input'&&String(n.props['aria-label']).startsWith('Waits for you if it stops again within'))[0];
  const sign=()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Review and sign')!;
  await act(async()=>input().props.onChange({target:{value:'0'}}));
  expect(JSON.stringify(view!.toJSON())).toContain('Enter at least 5 seconds.');
  expect(sign().props.disabled).toBe(true);
  // The check sees the wire seconds, not the typed number: "1" with minutes selected is 60 s, above 5 s.
  expect(input().props['aria-label']).toBe('Waits for you if it stops again within, in minutes');
  await act(async()=>input().props.onChange({target:{value:'1'}}));
  expect(JSON.stringify(view!.toJSON())).not.toContain('Enter at least');
  expect(sign().props.disabled).toBe(false);
  await act(async()=>sign().props.onClick());
  const sent=(vi.mocked(consoleCall).mock.calls.find(([,x])=>!!(x as {answers?:unknown}).answers)![1] as {answers:Record<string,string>}).answers;
  expect(sent['global.circuit_breaker.retrip_escalation_window_s']).toBe('60');
  expect(onProposed).toHaveBeenCalledWith('p-9');
 });
});
