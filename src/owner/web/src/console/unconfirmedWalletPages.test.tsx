// The whole page beside a connected wallet Orbit can't confirm as the user's: no page, setting or question shows its address or
// offers it as a choice, and none breaks. The user's own wallet is unchanged.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {App} from '../App';
import {consoleCall,type NetworkCapability} from '../api';
import {initialTab,onboardingFrom,onlyUnconfirmedSafes} from '../landing';
import {OwnerShell,NOT_CONFIRMED_NOTE,WalletAddress,shellSafes} from './OwnerShell';
import {OWNER_SECTIONS,SETTINGS_GROUPS,serializeOwnerNavigation,type OwnerRoute,type SafeScope} from './ownerNavigation';
import {scopeForSafe} from './ownerShellModel';
import {globalPortfolioModel,type GlobalPortfolioSnapshot} from './portfolioModel';
// They need a browser wallet, and name no wallet of their own.
vi.mock('../components/GlobalMandatePanel',()=>({GlobalMandatePanel:()=>null}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});

const X='0x'+'4'.repeat(40),MINE='0x'+'6'.repeat(40),ZERO='0x'+'0'.repeat(40),module='0x'+'5'.repeat(40);
const other={name:'base-safe-0955',chain:'base',safe:X,module,default_context:false,ownership_not_confirmed:true};
const empty={name:'my-safe',chain:'base',safe:ZERO,module:ZERO,default_context:true};
const mine={name:'base-safe',chain:'base',safe:MINE,module,default_context:true};
const networks=[{chain:'base',chain_id:8453},{chain:'mainnet',chain_id:1},{chain:'hyperevm',chain_id:999}] as NetworkCapability[];
const scopeOf=(r:typeof mine)=>scopeForSafe(r,networks)!;
const wallet=(name:string,address:string)=>({safe:name,machine:name,safe_address:address,chain:'base',chain_id:8453,as_of:'2026-12-22T04:00:00Z',block:1,data_age_seconds:1,accounting_basis:'oracle_reference_usd',nav:{amount:'0.00',evm_amount:'0.00',currency:'USD (oracle reference)',decimals:18},idle_balances:[],positions:[],warnings:[]});
/** As Orbit sends it: the empty place a first setup fills later is in the list, with no address and no value. */
const portfolio=(...wallets:unknown[])=>({core_accounts:[],gas_wallets:[],global:{nav:{amount:'0.00',evm_amount:'0.00'}},safes:[{aliases:['my-safe'],chain:'base',safe:'my-safe',safe_address:null,safe_note:'No Safe is set up yet.'},...wallets]}) as unknown as GlobalPortfolioSnapshot;

const open=async(route:OwnerRoute|null,safes:unknown[],tab:'wizard'|'console'='console',doc:unknown=portfolio(wallet('base-safe-0955',X)),onboarding:unknown={})=>{
 await act(async()=>view?.unmount());
 const loc={pathname:'/',search:route?serializeOwnerNavigation(route):'',hash:'',href:'http://localhost/',origin:'http://localhost'};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',Object.assign(new EventTarget(),{setInterval,clearInterval,setTimeout,clearTimeout,location:loc}));
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('document',Object.assign(new EventTarget(),{visibilityState:'visible',activeElement:null,getElementById:()=>null,querySelector:()=>null,querySelectorAll:()=>[]}));
 vi.stubGlobal('history',{state:null,pushState:changeUrl,replaceState:changeUrl});
 const home={agent:{state:'running'},needs_you:[],overview:{needs_read:true,not_read:[]},portfolio:doc,protection:{networks:[]},activity:[],readiness:null,terms:null};
 vi.stubGlobal('fetch',vi.fn(async(url:unknown)=>String(url).includes('/api/owner/home')?new Response(JSON.stringify(home),{status:200}):new Response(JSON.stringify({error:'not now'}),{status:503})));
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='list_safes')return safes;
  if(name==='get_onboarding_status')return onboarding;
  if(name==='batch_prerequisites'||name==='get_batch_prerequisites')return {machine:'base-safe-0955',chain:'base',safe_address:X,can_generate:true};
  throw Object.assign(new Error('not now'),{status:503});
 });
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab={tab} onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 return JSON.stringify(view!.toJSON());
};
const everyPage=(scope?:SafeScope):OwnerRoute[]=>[
 ...OWNER_SECTIONS.map(page=>({page,...(scope?{scope}:{})}) as OwnerRoute),{page:'approvals',...(scope?{scope}:{})},{page:'changes',...(scope?{scope}:{})},{page:'setup',...(scope?{scope}:{})},
 ...SETTINGS_GROUPS.flatMap(g=>g.items.map(i=>({page:'settings',group:g.id,item:i.id,...(scope?{scope}:{})}) as OwnerRoute)),
];
const at=(r:OwnerRoute)=>[r.page,r.item,r.scope?'chosen':'all'].filter(Boolean).join(' ');

describe('beside a connected wallet Orbit can’t confirm',()=>{
 it.each([['alone',[other,empty],X],['beside the user’s own',[other,mine],MINE]] as const)('no page shows its address, and none breaks: %s',async(_n,safes,_own)=>{
  const doc=portfolio(wallet('base-safe-0955',X),...(safes.includes(mine as never)?[wallet('base-safe',MINE)]:[]));
  let noted=0;
  for(const scope of [undefined,scopeOf(other as never)])for(const route of everyPage(scope)){
   const text=await open(route,[...safes],'console',doc);
   expect(text.length,at(route)).toBeGreaterThan(200);
   expect(text.toLowerCase().includes(X),`${at(route)} shows the address`).toBe(false);
   if(scope&&text.includes(NOT_CONFIRMED_NOTE))noted++;
  }
  expect(noted,'pages that say why').toBeGreaterThan(20);
 },60_000);
 it('the plain link opens Overview with the note, not a question and not a setup',async()=>{
  expect(onlyUnconfirmedSafes([other,empty])).toBe(true);
  expect(onlyUnconfirmedSafes([other,mine])).toBe(false);
  expect(onlyUnconfirmedSafes([empty])).toBe(false);
  expect(onlyUnconfirmedSafes([])).toBe(false);
  expect(onlyUnconfirmedSafes(null)).toBe(false);
  expect(initialTab(null,'settled')).toBe('console');
  expect(initialTab('setup','settled')).toBe('wizard');
  expect(initialTab(null,onboardingFrom(null,0))).toBe('wizard');
  const text=await open(null,[other,empty]);
  expect(text).toContain(NOT_CONFIRMED_NOTE);
  expect(text).not.toContain('Which wallet did you mean?');
 });
 const setup:OwnerRoute={page:'setup',section:'progress',journey:{kind:'initial',destination:{chain:'base',chainId:8453}}};
 it('a first setup asks nothing about it; beside the user’s own wallet only that one is offered',async()=>{
  expect(await open(setup,[other,empty],'wizard')).not.toContain('Which wallet did you mean?');
  const both=await open(setup,[other,mine],'wizard');
  expect(both).toContain('Which wallet did you mean?');
  expect(both).toContain(MINE);expect(both).not.toContain(X);
  expect(view!.root.findAll(n=>n.type==='div'&&n.props.className==='wz-wallet-choice')).toHaveLength(1);
 });
 it('adding a network neither picks nor offers it, as the new wallet or as the source',async()=>{
  const eth={...mine,name:'mainnet-safe',chain:'mainnet'};
  const add:OwnerRoute={page:'setup',section:'progress',journey:{kind:'add-chain',source:scopeOf(eth),destination:{chain:'base',chainId:8453},returnTo:'manage_networks'}};
  const text=await open(add,[other,eth],'wizard');
  expect(text).not.toContain(X);expect(text).not.toContain('Which wallet are you adding this network to?');
  expect((globalThis.location as unknown as {search:string}).search).not.toContain(X);
 });
 it('the bare address component says why, only for that wallet',async()=>{
  const safes=shellSafes([other,mine],[scopeOf(other as never),scopeOf(mine)]);
  await act(async()=>{view=create(<OwnerShell route={{page:'home'}} navigate={vi.fn()} safes={safes} agentHidden><WalletAddress value={X.toUpperCase().replace('0X','0x')} chain="base"/><WalletAddress value={MINE} chain="base"/></OwnerShell>);});
  const text=JSON.stringify(view!.toJSON()).toLowerCase();
  expect(text).not.toContain(X);expect(text).toContain(MINE);expect(text).toContain(NOT_CONFIRMED_NOTE.toLowerCase());
 });
 it('the empty place for a new wallet is no wallet; one with an address and no value counts as not read',()=>{
  const m=globalPortfolioModel(portfolio(wallet('base-safe',MINE)));
  expect(m.warnings).toEqual([]);expect(m.nav).toBe(0n);
  const {nav:_nav,...unread}=wallet('base-safe',MINE);
  expect(globalPortfolioModel(portfolio(unread)).warnings.join()).toContain('couldn’t be read');
 });
});
