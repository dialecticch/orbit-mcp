import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {App} from '../App';
import {consoleCall,type NetworkCapability} from '../api';
import {serializeOwnerNavigation} from '../console/ownerNavigation';
import {noRetryStep} from './FundingPlanCard';
import {PLAN_READ_RETRY_MS,PLAN_READ_TRIES} from './AddNetworkPlan';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getReviewedBatchStatus:vi.fn()}));
vi.mock('./ProductionSetupAdapter',()=>({ProductionSetupAdapter:()=><div data-stop="adapter"/>}));
const sign=vi.hoisted(()=>vi.fn());
vi.mock('wagmi',async original=>({...await original<typeof import('wagmi')>(),useSignMessage:()=>({signMessageAsync:sign,isPending:false}),useAccount:()=>({isConnected:true})}));
vi.mock('@rainbow-me/rainbowkit',async original=>({...await original<typeof import('@rainbow-me/rainbowkit')>(),useConnectModal:()=>({openConnectModal:vi.fn()})}));
// Adding a network reads Orbit's spending plan for it on the picker, says what will happen, and one Add click approves the
// plan and is the go-ahead to start; a short agent wallet falls back to the funding screen.
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});
const networks:NetworkCapability[]=[
 {chain:'base',chain_id:8453,native_symbol:'ETH',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:true,note:''},
 {chain:'hyperevm',chain_id:999,native_symbol:'HYPE',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:false,note:''},
];
const address='0x'+'2'.repeat(40),module='0x'+'5'.repeat(40),digest='0x'+'a'.repeat(64);
const source={safe:'base-safe',chain:'base',chainId:8453,address};
const consentKey=`orbit:add-network-start:hyperevm:${address}`;
const LINE='Up to 0.002 ETH moves from your agent’s Base wallet to its HyperEVM wallet, about $6.';
const plan=(over:Record<string,unknown>={})=>({digest,status:'awaiting_approval',approved:false,expires_at:4102444800,note:'Approve once.',
 networks:[{chain:'hyperevm',name:'HyperEVM',lines:[{id:'gas-hyperevm',kind:'gas_route',words:LINE}]}],...over});
function refusal(data:Record<string,unknown>,message='Refused.'){return Object.assign(new Error(message),{data});}
let storage:Map<string,string>;let pushed:string[];
let extra:Record<string,(args:unknown)=>unknown>={};
async function mount(fundingPlan:()=>Promise<unknown>,more:Record<string,(args:unknown)=>unknown>={}){
 extra=more;
 storage=new Map();pushed=[];
 vi.stubGlobal('localStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>{storage.set(k,v);},removeItem:(k:string)=>{storage.delete(k);}});
 const loc={pathname:'/owner',search:serializeOwnerNavigation({page:'setup',section:'network',journey:{kind:'add-chain',source,returnTo:'manage_networks'},returnTo:{page:'settings',scope:source}}),hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:(s:unknown,t:string,url:string)=>{pushed.push(url);changeUrl(s,t,url);},replaceState:changeUrl});
 vi.mocked(consoleCall).mockImplementation(async(name:string,args?:unknown)=>{
  if(name==='list_safes')return [{name:'base-safe',chain:'base',safe:address,module}];
  if(name==='get_onboarding_status')return {initial_setup:false,initial_chain:'base',onboarding_surface:'wizard',quick_setup:{}};
  if(name==='get_funding_plan')return fundingPlan();
  if(name in extra)return extra[name](args);
  throw new Error('Unexpected '+name);
 });
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 const radio=view!.root.findAllByType('input').find(i=>i.props.value==='hyperevm')!;
 await act(async()=>{radio.props.onChange();});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
}
const text=()=>JSON.stringify(view!.toJSON());
const button=(label:string)=>view!.root.findAllByType('button').find(b=>b.children.join('')===label);
const approvals=(f:ReturnType<typeof vi.fn>)=>f.mock.calls.filter(([url])=>url==='/api/onboarding/funding-plan/approve');
const planCalls=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='get_funding_plan').map(([,args])=>args);
const navigatedToHyperEvm=()=>pushed.some(url=>/nav_destination_chain=hyperevm/.test(url)&&/nav_section=progress/.test(url));

it('reads the spending plan for the picked network and says what will happen before Add',async()=>{
 await mount(async()=>plan());
 expect(planCalls()).toContainEqual({chains:['hyperevm'],refresh:true});
 expect(text()).toContain('Your agent’s wallet on Base pays the setup fees.');
 expect(text()).toContain(LINE);
 expect(text()).toContain('Add approves these fees now. You approve the setup with your wallet at the end.');
 // The new network's wallet may pay a swap fee that follows the plan; said before the Add click.
 expect(text()).toContain('Swaps may pay a fee, depending on your Orbit plan. Your agent shows it before each swap.');
 expect(button('Add HyperEVM')).toBeDefined();
 expect(storage.has(consentKey)).toBe(false);
});

it('Add approves the plan shown, stores the go-ahead and opens setup for the network',async()=>{
 const fetchMock=vi.fn(async()=>new Response(JSON.stringify(plan({status:'active',approved:true}))));
 vi.stubGlobal('fetch',fetchMock);
 await mount(async()=>plan());
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(approvals(fetchMock)).toHaveLength(1);
 const [,init]=approvals(fetchMock)[0] as unknown as [string,RequestInit];
 expect(JSON.parse(String(init.body))).toEqual({digest});
 expect(storage.get(consentKey)).toBe('yes');
 expect(navigatedToHyperEvm()).toBe(true);
 // The summary said the swap-fee line for this network; the Approve screen then doesn't repeat it.
 expect(storage.get('orbit:swap-fee-said:hyperevm')).toBe('yes');
});

it('an already approved plan covering the network needs no second approval',async()=>{
 const fetchMock=vi.fn(async()=>new Response('{}'));vi.stubGlobal('fetch',fetchMock);
 await mount(async()=>plan({status:'active',approved:true}));
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(approvals(fetchMock)).toHaveLength(0);expect(storage.get(consentKey)).toBe('yes');expect(navigatedToHyperEvm()).toBe(true);
});

it('a short agent wallet offers funding gas from another address, with no Orbit-wallet button yet',async()=>{
 const fetchMock=vi.fn(async()=>new Response('{}'));vi.stubGlobal('fetch',fetchMock);
 await mount(async()=>{throw refusal({code:'source_reserve_short',retry:false});});
 expect(text()).toContain('Adding HyperEVM needs more network fees than your agent’s wallet has. Choose where they come from.');expect(text()).not.toContain('Base');
 expect(button('Fund gas from Orbit wallet')).toBeUndefined();
 await act(async()=>{button('Send them from another wallet')!.props.onClick();});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(approvals(fetchMock)).toHaveLength(0);
 expect(storage.get(consentKey)).toBe('yes');expect(navigatedToHyperEvm()).toBe(true);
});

it('any other refusal says what to do and still lets the owner continue',async()=>{
 await mount(async()=>{throw refusal({code:'gas_price_unavailable',retry:false});});
 expect(text()).toContain(noRetryStep('gas_price_unavailable'));
 expect(button('Check again')).toBeDefined();
 await act(async()=>{button('Check again')!.props.onClick();});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(planCalls().length).toBe(2);
 const go=button('Continue');expect(go).toBeDefined();expect(go!.props.disabled).toBeFalsy();
 await act(async()=>{go!.props.onClick();});
 expect(navigatedToHyperEvm()).toBe(true);
 // The plain way through keeps no go-ahead, so the next step still asks.
 expect(storage.has(consentKey)).toBe(false);
});

// Add approves the whole plan, so every spend in it is shown before the click, on every network; a plan that isn't well
// formed is never approved.
it('shows every spend the Add click approves, on every network',async()=>{
 const BASE_LINE='Up to 0.0003 ETH for your guardian on Base.';
 await mount(async()=>plan({networks:[{chain:'hyperevm',name:'HyperEVM',lines:[{id:'gas-hyperevm',kind:'gas_route',words:LINE}]},{chain:'base',name:'Base',lines:[{id:'g-base',kind:'guardian',words:BASE_LINE}]}]}));
 expect(text()).toContain(LINE);
 expect(text()).toContain(BASE_LINE);
 expect(text()).toContain('Approve once.');
});
it('never approves a plan that isn’t well formed',async()=>{
 const f=vi.fn(async()=>new Response('{}'));
 await mount(async()=>plan({digest:'not-a-digest'}));
 vi.stubGlobal('fetch',f);
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(approvals(f)).toHaveLength(0);
 expect(text()).not.toContain('Your agent’s wallet on Base pays the setup fees.');
});
// A refused approval (the plan changed or ran out) never goes ahead. The page reads the plan again
// and waits for a new click; the next Add approves the new plan, never the old one.
it('a refused approval reads the plan again and waits for a new click',async()=>{
 const NEW='0x'+'b'.repeat(64);
 const fetchMock=vi.fn(async()=>new Response(JSON.stringify({error:'The plan changed.'}),{status:409}));
 vi.stubGlobal('fetch',fetchMock);
 let n=0;await mount(async()=>++n===1?plan():plan({digest:NEW}));
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(storage.has(consentKey)).toBe(false);
 expect(navigatedToHyperEvm()).toBe(false);
 expect(planCalls().length).toBeGreaterThanOrEqual(2);
 expect(text()).toContain('The plan changed.');expect(text()).not.toContain('Your fees changed');
 fetchMock.mockImplementation(async()=>new Response(JSON.stringify(plan({digest:NEW,status:'active',approved:true}))));
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 const all=approvals(fetchMock),last=all[all.length-1] as unknown as [string,RequestInit];
 expect(JSON.parse(String(last[1].body))).toEqual({digest:NEW});
});
// The line under Add gives the reason Orbit gave, and never claims more than is known.
it.each([
 [409,{error:'This spending plan has expired, so nothing more is sent under it. Review a new one.'},'This spending plan has expired, so nothing more is sent under it. Review a new one.'],
 [503,{error:'Orbit isn\'t ready yet. Try again in a moment.'},'Orbit isn\'t ready yet. Try again in a moment.'],
 [401,{error:'raw access detail'},'This couldn’t be approved. Nothing was changed. Check the details and try again.'],
 [400,{},'This couldn’t be approved. Nothing was changed. Check the details and try again.'],
 [500,{},'This couldn’t be approved. Check the details and try again.'],
])('a refused Add (%s) says why',async(status,body,line)=>{
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify(body),{status})));
 await mount(async()=>plan());
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(text()).toContain(line);
 expect(text()).not.toContain('Your fees changed');expect(text()).not.toContain('raw access detail');
 if(status===500)expect(text()).not.toContain('Nothing was changed');
 expect(storage.has(consentKey)).toBe(false);expect(navigatedToHyperEvm()).toBe(false);
});
// Sending gas yourself is the go-ahead, so the button says that setup then starts by itself.
it('says that adding starts by itself once the gas arrives',async()=>{
 await mount(async()=>{throw refusal({code:'source_reserve_short',retry:true});});
 expect(text()).toContain('Orbit starts adding HyperEVM as soon as they arrive.');
});
// A network error on Add says that Orbit couldn't be reached, not that the fees changed.
it('a network error on Add says Orbit couldn’t be reached',async()=>{
 vi.stubGlobal('fetch',vi.fn(async()=>{throw new TypeError('Failed to fetch');}));
 await mount(async()=>plan());
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(text()).toContain('Orbit couldn’t be reached. Try again.');
 expect(text()).not.toContain('Nothing was approved');
 expect(text()).not.toContain('Your fees changed');
 expect(navigatedToHyperEvm()).toBe(false);
});

// When Orbit offers it, the Orbit wallet pays the agent's Base gas. The amount is on the button;
// that one click is the confirm and the go-ahead; progress follows quietly and setup opens when the gas is there.
const REVISION='0x'+'c'.repeat(64);
const short=()=>{throw refusal({code:'source_gas_short',retry:false,options:['other_address','orbit_wallet']});};
const check=(over:Record<string,unknown>={},top:Record<string,unknown>={})=>({chain:'hyperevm',operator:address,revision:REVISION,base_balance_wei:'100',needed_wei:'700000000000100',shortfall_wei:'700000000000000',shortfall_native:'0.0007 ETH',approx_usd:null,refusal_code:'source_gas_short',
 gas_top_up:{installed:true,amount_per_call_wei:'400000000000000',safe_wrapped_native_wei:'0',swappable_from:['USDC'],calls_needed:2,total_wei:'800000000000000',wait_seconds:0,can_orbit_wallet_pay:true,...top},options:['orbit_wallet','send_yourself'],...over});
const confirms=(f:ReturnType<typeof vi.fn>)=>f.mock.calls.filter(([url])=>url==='/api/onboarding/base-gas-top-up/confirm');
const settle=async()=>{for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});};

it('puts the Orbit wallet amount on the button, and that one click confirms it and opens setup once the gas is there',async()=>{
 const fetchMock=vi.fn(async()=>new Response(JSON.stringify({accepted:true,job:'j1'})));vi.stubGlobal('fetch',fetchMock);
 await mount(async()=>short(),{get_add_network_gas_check:()=>check(),get_base_gas_top_up_status:()=>({state:'done',job:'j1',chain:'hyperevm',calls_done:2,calls_total:2,shortfall_wei:'0'})});
 await settle();
 expect(vi.mocked(consoleCall).mock.calls).toContainEqual(['get_add_network_gas_check',{chain:'hyperevm'},{fresh:true}]);
 expect(text()).toContain('Your Orbit wallet can send 0.0008 ETH for it, swapping a little USDC first.');
 const pay=button('Send 0.0008 ETH from Orbit wallet');expect(pay).toBeDefined();expect(pay!.props.disabled).toBeFalsy();
 await act(async()=>{pay!.props.onClick();});await settle();
 expect(confirms(fetchMock)).toHaveLength(1);
 const [,init]=confirms(fetchMock)[0] as unknown as [string,RequestInit];
 expect(JSON.parse(String(init.body))).toEqual({revision:REVISION,amount_wei:'800000000000000'});
 expect((init.headers as Record<string,string>).Authorization).toMatch(/^Bearer /);expect(init.method).toBe('POST');
 expect(storage.get(consentKey)).toBe('yes');expect(navigatedToHyperEvm()).toBe(true);
});

it('shows quiet progress while the gas is on its way',async()=>{
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({accepted:true,job:'j1'}))));
 await mount(async()=>short(),{get_add_network_gas_check:()=>check({},{safe_wrapped_native_wei:'800000000000000'}),get_base_gas_top_up_status:()=>({state:'topping_up',job:'j1',chain:'hyperevm',calls_done:1,calls_total:2})});
 await settle();
 expect(text()).toContain('Your Orbit wallet can send 0.0008 ETH for it.');
 await act(async()=>{button('Send 0.0008 ETH from Orbit wallet')!.props.onClick();});await settle();
 expect(text()).toContain('Sending network fees to your agent… 1 of 2');
 expect(button('Send 0.0008 ETH from Orbit wallet')).toBeUndefined();
 expect(navigatedToHyperEvm()).toBe(false);
});

it('a changed amount reads the check again and waits for a new click',async()=>{
 const fetchMock=vi.fn(async()=>new Response(JSON.stringify({error:'The amount changed since you saw it. Check the new amount and confirm again.',data:{code:'changed',retry:true}}),{status:409}));vi.stubGlobal('fetch',fetchMock);
 let n=0;await mount(async()=>short(),{get_add_network_gas_check:()=>++n===1?check():check({},{total_wei:'1200000000000000',calls_needed:3})});
 await settle();
 await act(async()=>{button('Send 0.0008 ETH from Orbit wallet')!.props.onClick();});await settle();
 expect(text()).toContain('The amount changed since you saw it. Check the new amount and confirm again.');
 expect(button('Send 0.0012 ETH from Orbit wallet')).toBeDefined();
 // The sentence reads before the new amount it asks the owner to check.
 expect(text().indexOf('The amount changed since you saw it.')).toBeLessThan(text().indexOf('Your Orbit wallet can send 0.0012 ETH'));
 expect(storage.has(consentKey)).toBe(false);expect(navigatedToHyperEvm()).toBe(false);
});

it('a stopped top-up says so in Orbit’s words and keeps both ways open',async()=>{
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({accepted:true,job:'j1'}))));
 const STOP='Orbit couldn’t swap for the gas, so it stopped. Nothing else was sent. Try again in a moment.';
 await mount(async()=>short(),{get_add_network_gas_check:()=>check(),get_base_gas_top_up_status:()=>({state:'stopped',job:'j1',chain:'hyperevm',calls_done:0,calls_total:2,stopped:STOP})});
 await settle();
 await act(async()=>{button('Send 0.0008 ETH from Orbit wallet')!.props.onClick();});await settle();
 expect(text()).toContain(STOP);
 expect(button('Try again')).toBeDefined();
 expect(button('Send them from another wallet')).toBeDefined();
 expect(navigatedToHyperEvm()).toBe(false);
});

it('when the Orbit wallet can’t pay, only the other way is offered',async()=>{
 await mount(async()=>short(),{get_add_network_gas_check:()=>check({revision:null,options:['send_yourself']},{can_orbit_wallet_pay:false})});
 await settle();
 expect(view!.root.findAllByType('button').some(b=>/from Orbit wallet/.test(b.children.join('')))).toBe(false);
 expect(button('Send them from another wallet')).toBeDefined();
});

it('when the gas is already there, the Orbit wallet button just continues',async()=>{
 const fetchMock=vi.fn(async()=>new Response('{}'));vi.stubGlobal('fetch',fetchMock);
 await mount(async()=>short(),{get_add_network_gas_check:()=>check({shortfall_wei:'0',revision:null,gas_top_up:null,options:[]})});
 await settle();
 const go=button(`Add HyperEVM`);expect(go).toBeDefined();
 await act(async()=>{go!.props.onClick();});await settle();
 expect(confirms(fetchMock)).toHaveLength(0);expect(navigatedToHyperEvm()).toBe(true);
});

// Add asks Orbit first whether the plan and the limits go in one signature. Yes: the one screen
// replaces approving the plan here and the limits step later. No: Add, unchanged.
const ONE_Q={status:'needs_owner_signature',changed:false,message_to_sign:'Orbit setup approval: spending plan and limits\nCheck code: 0xabc/1',limits_change:'Limits v2: unchanged, adding your HyperEVM Safe, counted in US dollars',limits_currency:'usd-reference',
 mandate:[{label:'Per-action cap',value:'$500.00'}],currency_by_safe:[],who_signs:'One wallet signs.',
 check_code_parts:{plan_digest:digest,plan_expires_at:4102444800,proposal_id:'p1',mandate_keccak:'0x'+'e'.repeat(64),check_code:'0xabc',safes:[{network:'base',chain_id:8453,address,not_created_yet:false},{network:'hyperevm',chain_id:999,address,not_created_yet:true,owners:['0x'+'a'.repeat(40)],threshold:1}]},
 plan:plan(),proposal_id:'p1',limits_version:2,confirm:'ref-1',expires_at:4102444800,valid_for_s:900};
const asked=(f:ReturnType<typeof vi.fn>)=>f.mock.calls.filter(([url])=>url==='/api/onboarding/setup-approval/question');
it('Add asks for one signature first; approving it goes ahead without approving the plan twice',async()=>{
 sign.mockResolvedValue('0x'+'9'.repeat(130));
 const f=vi.fn(async(url:string)=>new Response(JSON.stringify(url.endsWith('/question')?ONE_Q:{status:'approved',owner_sentence:'Your spending plan is approved and your limits are active.',signed_by:address,limits:{},plan:{},next:''})));
 vi.stubGlobal('fetch',f);
 await mount(async()=>plan());
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(asked(f)).toHaveLength(1);
 expect(text()).toContain('Per-action cap');expect(text()).toContain('not created yet');
 expect(approvals(f)).toHaveLength(0);expect(navigatedToHyperEvm()).toBe(false);
 await act(async()=>{button('Sign and approve')!.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(sign).toHaveBeenCalledWith({message:ONE_Q.message_to_sign});
 expect(approvals(f)).toHaveLength(0);
 expect(storage.get(consentKey)).toBe('yes');expect(navigatedToHyperEvm()).toBe(true);
});
it('when Orbit says two signatures, Add approves the plan as today',async()=>{
 const f=vi.fn(async(url:string)=>url.endsWith('/question')?new Response(JSON.stringify({error:'Two.',code:'combined_not_available',two_signatures:true}),{status:409}):new Response(JSON.stringify(plan({status:'active',approved:true}))));
 vi.stubGlobal('fetch',f);
 await mount(async()=>plan());
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(asked(f)).toHaveLength(1);expect(approvals(f)).toHaveLength(1);expect(navigatedToHyperEvm()).toBe(true);
});

// With the agent short on Base, the plan has the Safe top it up first, shown in the same list and
// approved by the same Add click; when the Safe can't pay, Orbit's reason names the Safe's fix before sending by hand.
it('a Safe-paid top-up is one more line in the same list, approved by the same Add',async()=>{
 const TOP_UP='Your Safe sends up to 0.003 ETH to your agent’s wallet on Base first, swapping up to 9.13 USDC for it, so it can pay for the gas moves in this plan. Network fees up to 0.0001 ETH.';
 const fetchMock=vi.fn(async()=>new Response(JSON.stringify(plan({status:'active',approved:true}))));
 vi.stubGlobal('fetch',fetchMock);
 await mount(async()=>plan({networks:[{chain:'base',name:'Base',lines:[{id:'safe_top_up:base',kind:'safe_top_up',words:TOP_UP}]},{chain:'hyperevm',name:'HyperEVM',lines:[{id:'gas-hyperevm',kind:'gas_route',words:LINE}]}]}));
 expect(text()).toContain(TOP_UP);
 expect(text()).toContain(LINE);
 expect(text().indexOf(TOP_UP)).toBeLessThan(text().indexOf(LINE));
 await act(async()=>{button('Add HyperEVM')!.props.onClick();});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(approvals(fetchMock)).toHaveLength(1);
 expect(navigatedToHyperEvm()).toBe(true);
});

it('when the Safe can’t pay, Orbit’s reason names the Safe’s fix first and the other way stays open',async()=>{
 const WHY='The agent’s wallet on Base needs 0.0027 ETH more for the gas moves in this plan. Add Gas Top Up to your Safe on Base so your Safe can pay for it, or send 0.0027 ETH to the agent’s wallet on Base yourself.';
 await mount(async()=>{throw refusal({code:'source_gas_short',retry:false,options:['install_gas_top_up','send_yourself']},WHY);});
 expect(text()).toContain(WHY);
 expect(button('Send them from another wallet')).toBeDefined();
 expect(button('Fund gas from Orbit wallet')).toBeUndefined();
});

// A plan Orbit can't price for a moment (retry: true) is read again by the page itself, so the owner keeps the one Add
// click and its go-ahead instead of falling to Continue and a second start click later.
const reads=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='get_funding_plan').length;
it('a plan Orbit can’t price for a moment is read again by itself, then Add works as usual',async()=>{
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  let n=0;
  await mount(async()=>{if(n++===0)throw refusal({code:'gas_price_unavailable',retry:true},'Orbit couldn’t price the gas for HyperEVM right now. Try again in a moment.');return plan();});
  expect(reads()).toBe(1);
  expect(text()).toContain('Checking what this costs…');
  expect(text()).not.toContain('Continue');
  await act(async()=>{await vi.advanceTimersByTimeAsync(PLAN_READ_RETRY_MS);});
  await act(async()=>{await vi.advanceTimersByTimeAsync(0);});
  expect(reads()).toBe(2);
  expect(text()).toContain(LINE);
  expect(text()).toContain('Add HyperEVM');
 }finally{vi.useRealTimers();}
});
it('a plan Orbit keeps failing to price says so after a few tries and still lets the owner continue',async()=>{
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  await mount(async()=>{throw refusal({code:'gas_price_unavailable',retry:true},'Orbit couldn’t price the gas for HyperEVM right now. Try again in a moment.');});
  for(let i=0;i<PLAN_READ_TRIES+2;i++){await act(async()=>{await vi.advanceTimersByTimeAsync(PLAN_READ_RETRY_MS);});await act(async()=>{await vi.advanceTimersByTimeAsync(0);});}
  expect(reads()).toBe(1+PLAN_READ_TRIES);
  expect(text()).toContain('Orbit couldn’t price the gas for HyperEVM right now.');
  expect(text()).toContain('Check again');
  expect(text()).toContain('Continue');
 }finally{vi.useRealTimers();}
});
it('a refusal Orbit doesn’t call temporary is never read again by itself',async()=>{
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  await mount(async()=>{throw refusal({code:'gas_price_unavailable',retry:false});});
  await act(async()=>{await vi.advanceTimersByTimeAsync(PLAN_READ_RETRY_MS*3);});
  expect(reads()).toBe(1);
  expect(text()).toContain('Continue');
 }finally{vi.useRealTimers();}
});
