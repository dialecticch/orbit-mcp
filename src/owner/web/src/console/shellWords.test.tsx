// The owner-words guard over every sentence the shell can show. The co-owner phrases are guarded for all sources by
// ownerWords.test.ts; this adds what the portal spec forbids in owner text: tool names, hashes and addresses, and jargon.
import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {AgentStatus,NeedsBell,PauseDialog,SafeSwitcher,Sidebar,shellSafes} from './OwnerShell';
import {HomeView,type HomeViewProps} from './HomePage';
import {AREA_LABELS,AREA_LEDES,SIDEBAR_ITEMS} from './sidebarModel';
import {pageNeeds,protectionNeeds} from './homeModel';
import {OnchainSection} from './OnchainPause';
import {PortfolioSummaryView} from './PortfolioPage';
import {portfolioSummary,activityFilters} from './overviewModel';
import {approvedPortfolio} from './__fixtures__/portfolio';
import type {GlobalPortfolioSnapshot} from './portfolioModel';
import {FILTERS} from './timelineModel';
import {STEP_TITLES} from './setupChecklist';
import {DECIDE_FAILED,RESET_FAILED} from './NeedsYouList';
import {PAUSE_FAILED,RESUME_FAILED,type AgentControl} from './shellContext';
import type {NeedItem,OnboardingStatus,TimelineEntry} from '../api';
import {ActivityView} from './ActivityPage';
import {PackagesView,PackageDetailView,RemovePanel} from './PackagesPage';
import {packageView} from './packagesModel';
import {BillingView,ChangePlanView} from './BillingPage';

/** What owner text never says (spec sections 1, 2 and 8). */
export const JARGON:RegExp[]=[
 /\b[a-z]+_[a-z_]+\b/,            // a tool or field name
 /0x[0-9a-f]{4,}/i,                // an address or hash
 /\bmodule\b/i,/\broot\b/i,/\bmandate\b/i,/\bcalldata\b/i,/\bnonce\b/i,/\bjson\b/i,/\brpc\b/i,
 /\bpackages?\b/i,/\bhash(es)?\b/i,/\bmachine\b/i,/\bcurator\b/i,
 /\bco-?owners?\b/i,/\bthe owners\b/i,
];
function visibleText(html:string):string {
 return html.replace(/<svg[\s\S]*?<\/svg>/g,' ').replace(/<[^>]+>/g,' ').replace(/&#x27;|&#39;/g,"'").replace(/&amp;/g,'&').replace(/\s+/g,' ');
}
function attributeText(html:string):string[] {
 return [...html.matchAll(/(?:aria-label|title)="([^"]*)"/g)].map(m=>m[1]);
}
function offences(text:string):string[] {return JARGON.filter(re=>re.test(text)).map(re=>`${re} in “${text}”`);}
/** 0.1.5: "Packages" is the name of a page in the approved sidebar (the
 * owner's word for what the agent can run). Only that exact page name is
 * allowed; "package" anywhere else in owner text is still jargon. */
const PAGE_NAMES=['Packages'];
function withoutPageNames(text:string):string {return PAGE_NAMES.reduce((t,name)=>t.split(name).join(' '),text);}

const agent=(state:AgentControl['state'],error:string|null=null):AgentControl=>({state,busy:false,error,requestPause:()=>{},resume:()=>{}});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};

describe('owner words in the 0.1.5 shell',()=>{
 it('the guard is not vacuous',()=>{
  for(const bad of ['Run get_portfolio again','Safe 0x1234abcd','The module is off','Sign the new root','Your mandate','Install a package','Check with the owners'])expect(offences(bad)).not.toEqual([]);
  expect(offences('Pause your agent?')).toEqual([]);
 });
 it('the sidebar, areas, marks and messages are plain',()=>{
  const texts=[...SIDEBAR_ITEMS.map(i=>i.label),...Object.values(AREA_LABELS),...Object.values(AREA_LEDES),...FILTERS.map(f=>f.label),...activityFilters([]).map(f=>f.label),...Object.values(STEP_TITLES).flatMap(t=>[t.title,t.sub]),PAUSE_FAILED,RESUME_FAILED,DECIDE_FAILED,RESET_FAILED];
  expect(texts.map(t=>PAGE_NAMES.includes(t)?'':t).flatMap(offences)).toEqual([]);
  expect(SIDEBAR_ITEMS.filter(i=>/package/i.test(i.label)).map(i=>i.label)).toEqual(PAGE_NAMES);
 });
 it('every page-side Needs-you sentence is plain',()=>{
  const waiting={safe:scope.safe,batch_prerequisites:{machine:scope.safe,root_update:{state:'waiting',tx_builder_json:{}}}} as unknown as OnboardingStatus;
  const items=[...pageNeeds({scopes:[scope,{...scope,safe:'eth-safe',chain:'mainnet'}],statuses:[waiting,{safe:'eth-safe'} as OnboardingStatus],setupDone:[true,false],noSafes:false}),...pageNeeds({scopes:[],statuses:[],setupDone:[],noSafes:true})];
  const prot=protectionNeeds([scope,{...scope,safe:'x'}],[{protection:{ready:false,status:'needs_funding',chain:'base'}} as unknown as OnboardingStatus,{protection:{ready:false,status:'needs_watchdog',chain:'base'}} as unknown as OnboardingStatus]);
  items.push(...prot);
  expect(items.length).toBe(5);
  expect(items.flatMap(i=>[i.title,i.detail??'',i.action?.label??'']).flatMap(offences)).toEqual([]);
 });
 it('every rendered state of Home, Agent, Activity, Portfolio, the sidebar and the dialog is plain',()=>{
  const doc={safes:[{...structuredClone(approvedPortfolio),safe:'base-safe',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]},warnings:[]}} as unknown as GlobalPortfolioSnapshot;
  const cashDoc={...doc,safes:[{...doc.safes[0],nav:{amount:'5',currency:'USD',decimals:6},positions:[],idle_balances:[{token:'USDC',amount:'5',address:'0x'+'4'.repeat(40),value:'5',quantity_unit:'USDC'}]}],global:{...doc.global,chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'5'}]}}} as unknown as GlobalPortfolioSnapshot;
  const T=1_793_000_000;
  const review:NeedItem={id:'review:pc',kind:'review',title:'Swap 300 USDC for NVDAc',detail:'Above your review line of $250 per action',network:'base',since:T,review:{id:'pc',mode:'veto_window',resolve_after:T+600,expires_unix:T+86_400},technical:{swapper_id:1,reason:'notional 300 exceeds'}};
  const notice:NeedItem={id:'breaker:x',kind:'notice',title:'Your loss limit paused new positions',detail:'Closing positions still works.',since:T,reset_safe:'base-safe',technical:{}};
  const entries:TimelineEntry[]=[
   {id:'1',time:T,category:'waiting',title:'Swap 300 USDC for NVDAc',line:'Waiting for you · above your review line of $250 per action',network:'base',review_id:'pc'},
   {id:'2',time:T-60,category:'stopped',title:'Swap',line:'Stopped by your limits: over your daily limit',network:'base',technical:{code:'caps.daily_deployment'}},
   {id:'3',time:T-120,category:'failed',title:'Put in USDC',line:'Didn’t go through',network:'base',dismiss_id:'3'},
   {id:'4',time:T-180,category:'payment',title:'Paid for Pro',line:'Payment',network:'base'},
   {id:'5',time:T-240,category:'info',title:'Gas top-up',line:'Done',network:'base'},
  ];
  const base:HomeViewProps={portfolio:{value:portfolioSummary(doc),failed:false,retry:()=>{}},since:612n*10n**18n,activity:{entries,failed:false,retry:()=>{}},needs:{server:[review,notice],page:[],failed:false},agent:agent('running'),protection:'off',onNeed:()=>{},onOpen:()=>{},onChanged:()=>{}};
  const noEntries={entries:null,failed:true,retry:()=>{}};
  const pages=[
   renderToStaticMarkup(<HomeView {...base}/>),
   renderToStaticMarkup(<HomeView {...base} agent={agent('paused',PAUSE_FAILED)} portfolio={{value:null,failed:true,retry:()=>{}}} activity={noEntries} needs={{server:null,page:[],failed:true}}/>),
   renderToStaticMarkup(<HomeView {...base} agent={agent(null)} portfolio={{value:null,failed:false,retry:()=>{}}} activity={{entries:null,failed:false,retry:()=>{}}} needs={{server:null,page:[],failed:false}} protection={null}/>),
   renderToStaticMarkup(<HomeView {...base} agent={agent('unknown')} needs={{server:[],page:[],failed:false}} activity={{entries:[],failed:false,retry:()=>{}}}/>),
   ...(['all','check','done','stopped','payments','safe'] as const).map(f=>renderToStaticMarkup(<ActivityView entries={entries} complete={false} failed={false} filter={f} onFilter={()=>{}} onRetry={()=>{}} onEarlier={()=>{}} onReview={()=>{}} onClear={async()=>{}}/>)),
   renderToStaticMarkup(<ActivityView entries={null} complete failed filter="all" onFilter={()=>{}} onRetry={()=>{}} onReview={()=>{}} onClear={async()=>{}}/>),
   renderToStaticMarkup(<ActivityView entries={[]} complete failed={false} filter="all" onFilter={()=>{}} onRetry={()=>{}} earlierFailed onEarlier={()=>{}} onReview={()=>{}} onClear={async()=>{}}/>),
   ...(['home','packages'] as const).map(current=>withoutPageNames(renderToStaticMarkup(<Sidebar current={current} onNavigate={()=>{}} onClose={()=>{}} waiting={2}/>))),
   ...(['running','paused'] as const).map(state=>renderToStaticMarkup(<AgentStatus agent={agent(state)}/>)),
   renderToStaticMarkup(<SafeSwitcher safes={shellSafes([{name:'base-safe'},{name:'eth-safe',display_name:'Savings'}],[scope,{...scope,safe:'eth-safe',chain:'mainnet',chainId:1}])} current={scope} open onToggle={()=>{}} onSelect={()=>{}} onManage={()=>{}}/>),
   ...[0,1,3].map(waiting=>renderToStaticMarkup(<NeedsBell waiting={waiting} open onToggle={()=>{}} onOverview={()=>{}}/>)),
   renderToStaticMarkup(<PauseDialog busy={false} error={PAUSE_FAILED} onConfirm={()=>{}} onCancel={()=>{}}/>),
   renderToStaticMarkup(<PauseDialog busy={false} error={null} onConfirm={()=>{}} onCancel={()=>{}} pausedNow/>),
   renderToStaticMarkup(<OnchainSection lines={[{safe:'b',network:'base',state:'paused',sentence:'Base: paused on-chain. Only you can lift it.'}]} onLift={()=>{}} lifting={false} liftResult={null}/>),
   ...['Everything across your 3 Safes.','Your Base Safe.'].map(sub=>renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(doc)} sub={sub}/>)),
   renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(cashDoc)} sub="Everything in your wallet."/>),
   renderToStaticMarkup(<PauseDialog busy onConfirm={()=>{}} onCancel={()=>{}} error={null}/>),
  ];
  const hits=pages.flatMap(html=>[visibleText(html),...attributeText(html)]).flatMap(offences);
  expect(hits).toEqual([]);
 });
 it('the shell sources carry no tool name or jargon in a quoted string shown to the owner',()=>{
  // Strings in the new files that are not code identifiers, CSS classes or data attributes.
  const files=['HomeSetup.tsx','setupChecklist.ts','OwnerShell.tsx','HomePage.tsx','OnchainPause.tsx','NetworkCheck.tsx','HomeParts.tsx','homeModel.ts','sidebarModel.ts','shellContext.tsx','ActivityPage.tsx','Timeline.tsx','NeedsYouList.tsx','timelineModel.ts','PortfolioPage.tsx','purposeModel.ts','NeedsYouCard.tsx','ActivityParts.tsx','overviewModel.ts'];
  const sentences=files.flatMap(f=>{
   const code=readFileSync(join(__dirname,f),'utf8').split('\n').filter(l=>!/^\s*(\/\/|\*|\/\*)/.test(l)).join('\n');
   return [...code.matchAll(/'([^'\n]*\s[^'\n]*)'|`([^`\n]*\s[^`\n]*)`/g)].map(m=>(m[1]??m[2]).replace(/\$\{[^}]*\}/g,'X')).filter(s=>!/[(){};=&|<>]/.test(s)).filter(s=>/[A-Z][a-z]/.test(s)&&!/^[\w-]+(\s[\w-]+)*$/.test(s.trim())||/[.’?]$/.test(s.trim()));
  });
  expect(sentences.length).toBeGreaterThan(10);
  expect(sentences.flatMap(offences)).toEqual([]);
 });
 it('the Packages, Billing and Change plan pages are plain',()=>{
  // The Packages route is the one place "package" is the owner's word (the
  // page's own name, its column and its sentences); only that word is
  // excused there, and only on that route. Token contract addresses (the
  // Tokens tab, chip titles) are shown in full on purpose, through the shared
  // Address component, so those renders aren't part of this sweep.
  const onPackagesRoute=(html:string)=>html.replace(/\bpackages?\b/gi,' ');
  expect(offences(onPackagesRoute('Install a package'))).toEqual([]);expect(offences('Install a package')).not.toEqual([]);
  const row={package_id:'dialectic/usd-yield',version:'0.4.2',name:'USD Yield',description:'Earns on your dollars.',curator:{id:'dialectic',pubkey:'k'},content_only:false,installed_on:['base-safe'],update_available:true,chains:[8453,1],access_min_tier:'pro',requires_paid_entitlement:true};
  const views=[packageView(row,[scope,{...scope,safe:'eth-safe',chain:'mainnet',chainId:1}]),packageView({...row,package_id:'dialectic/x',name:'Perp Hedger',installed_on:[],access_min_tier:null},[scope])];
  const detail={installed_on:[{safe:'base-safe',version:'0.4.1',update_available:true}],manifest:{chains:{'8453':{positions:[{positionId:'aave-usdc-supply',protocol:'Aave',vars:{label:'Lending USDC'}}],runtime_requirements:[{type:'feed_route'}]}}},declared_actions:{'8453':{status:'complete',positions:[{position_id:'aave-usdc-supply',actions:[{name:'lend_to_market'}]}]}}};
  const portfolio={safes:[{safe:'base-safe',positions:[{position_id:'aave-usdc-supply',value:'12'}]}]};
  const list={failed:false,onRetry:()=>{},onTab:()=>{},rank:1,details:{'dialectic/usd-yield':detail},busy:{},notes:{},onOpen:()=>{},onAdd:()=>{},onNeedsPlan:()=>{},onReview:()=>{}};
  const dp={view:views[0],detail,portfolio,rank:1,busy:false,note:null,onBack:()=>{},onAdd:()=>{},onUpdate:()=>{},onNeedsPlan:()=>{},onLimits:()=>{},onReview:()=>{},onPortfolio:()=>{}};
  const packagesPages=[
   ...(['installed','browse'] as const).map(tab=>renderToStaticMarkup(<PackagesView {...list} views={views} tab={tab}/>)),
   renderToStaticMarkup(<PackagesView {...list} views={views} tab="tokens" details={{}}/>),
   renderToStaticMarkup(<PackagesView {...list} views={null} failed tab="installed"/>),
   renderToStaticMarkup(<PackagesView {...list} views={[]} tab="installed" noSafes/>),
   renderToStaticMarkup(<PackageDetailView {...dp}/>),
   renderToStaticMarkup(<PackageDetailView {...dp} detail="failed"/>),
   renderToStaticMarkup(<PackageDetailView {...dp} view={null} missing="unknown"/>),
   renderToStaticMarkup(<RemovePanel view={views[0]} detail={detail} portfolio={portfolio} onClose={()=>{}}/>),
  ].map(onPackagesRoute);
  const bill={plan:'Pro',state:'ended',state_words:'Ended',next_payment_due:'2026-11-03T00:00:00Z',auto_renew:{on:true,words:'On.'},status_line:'Your paid plan has ended.',notices:[{title:'Your plan needs you',detail:null}]};
  const tiers=[{id:'free' as const,rank:0 as const,amount:null,token_symbol:'USDC' as const,period_s:null},{id:'pro' as const,rank:2 as const,amount:'200.00',token_symbol:'USDC' as const,period_s:2592000}];
  const plans={tiers,current:{tier:'pro' as const,state:'ended' as const,next_payment_due:null},packages:[{package_id:'a',name:'Borrow',min_tier:'pro' as const}],source:'signed_catalog' as const};
  const cp={billing:bill,usdc:'10',onPick:()=>{},onBack:()=>{},onContinue:()=>{},onRenewal:()=>{},onPaymentScreen:()=>{},onRetry:()=>{}};
  const billingPages=[
   renderToStaticMarkup(<BillingView billing={bill} plans={plans} payments={{lines:[{id:'p',date:'1 November 2026',what:'Paid for Pro',from:'Your Base wallet',amount:null,status:{pill:'done',words:'Paid'}}],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>),
   renderToStaticMarkup(<BillingView billing={null} failed payments={{lines:null,failed:true,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>),
   renderToStaticMarkup(<ChangePlanView {...cp} plans={{available:true,data:plans}} pick="pro"/>),
   renderToStaticMarkup(<ChangePlanView {...cp} plans={{available:true,data:{...plans,current:{...plans.current,state:'current'}}}} pick={null}/>),
   renderToStaticMarkup(<ChangePlanView {...cp} plans={{available:false}} pick={null}/>),
   renderToStaticMarkup(<ChangePlanView {...cp} plans="failed" pick={null}/>),
  ];
  expect([...packagesPages,...billingPages].flatMap(html=>[visibleText(html),...attributeText(html)]).flatMap(offences)).toEqual([]);
 });
});

