import type {OnboardingStatus} from '../api';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,describe,expect,it,vi} from 'vitest';
import type {NeedItem,TimelineEntry} from '../api';
import {money,type GlobalPortfolioSnapshot,type PortfolioSnapshot} from './portfolioModel';
import {approvedPortfolio} from './__fixtures__/portfolio';
import {portfolioHeadline} from './homeModel';
import {activityFilters,activityMatches,activityStatus,entriesFor,portfolioSummary,scopeDoc,sinceYesterday,topHoldingRows} from './overviewModel';
import {HomeView,leadSentence,overviewPageNeeds,type HomeViewProps} from './HomePage';
import {ActivityView} from './ActivityPage';
import {ActivityDrawer,reviewable} from './ActivityParts';
import {PortfolioSummaryView} from './PortfolioPage';
import {NeedsYouCard,bellNeeds} from './NeedsYouCard';
import type {AgentControl} from './shellContext';
import {decideReview} from '../api';
import {clearReviewHolds} from './reviewHold';
import {REVIEW_SENDING,REVIEW_SENT_UNCONFIRMED} from './NeedsYouList';
import {OWNER_SIGNED_EVENT} from '../ownerSign';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),decideReview:vi.fn(),resetLossLimit:vi.fn(),consoleCall:vi.fn()}));

const safe=(over:Partial<PortfolioSnapshot>,chain='base',id=8453,addr='1'):PortfolioSnapshot=>({...structuredClone(approvedPortfolio),safe:`${chain}-safe`,chain,chain_id:id,safe_address:'0x'+addr.repeat(40),accounting_basis:'oracle_reference_usd',...over} as PortfolioSnapshot);
const doc=(safes:(PortfolioSnapshot|{safe:string;error:string})[]):GlobalPortfolioSnapshot=>({safes,global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:safes.filter((s):s is PortfolioSnapshot=>!('error' in s)).map(s=>({chain:s.chain,chain_id:s.chain_id,value:s.nav.amount}))},warnings:[]}} as unknown as GlobalPortfolioSnapshot);
const usdc=(n:string,addr='5')=>({nav:{amount:n,currency:'USD',decimals:6},positions:[],idle_balances:[{token:'USDC',amount:n,address:'0x'+addr.repeat(40),value:n,quantity_unit:'USDC'}]});
const two=()=>doc([safe({}),safe(usdc('1'),'mainnet',1,'2')]);
const agent=(state:AgentControl['state']='running'):AgentControl=>({state,busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()});
// Ten minutes ago, but never before local midnight, so "Today" holds in a run just after midnight.
const T=Math.max(Math.floor(Date.now()/1000)-600,Math.floor(new Date().setHours(0,0,0,0)/1000)+1);
const entry=(id:string,category:TimelineEntry['category'],over:Partial<TimelineEntry>={}):TimelineEntry=>({id,time:T,category,title:`T ${id}`,line:'Done',network:'base',...over});
const unmatched=entry('event:PositionManaged:0xabc:9','info',{title:'A position changed with no matching Orbit action',line:'Check this · Orbit didn’t make this change',network:'mainnet',technical:{event:'PositionManaged',unmatched:true,transaction:'https://etherscan.io/tx/0xabc'}});
const props=(over:Partial<HomeViewProps>={}):HomeViewProps=>({portfolio:{value:portfolioSummary(two()),failed:false,retry:vi.fn()},activity:{entries:[entry('execution:a','done',{technical:{transaction:'https://basescan.org/tx/0x1',requested_by:'agent',safe:'base-safe'}})],failed:false,retry:vi.fn()},needs:{server:[],page:[],failed:false},agent:agent(),protection:'on',onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn(),...over});
type Node=ReactTestRenderer['root'];
const text=(node:Node):string=>node.children.map(c=>typeof c==='string'?c:text(c as Node)).join('');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();clearReviewHolds();});

describe('Overview lead sentence',()=>{
 it('the heading answers what needs you, or why Orbit can’t say',()=>{
  expect(leadSentence({agent:'running',needs:0})).toEqual(['Nothing needs you.','']);
  // A review the owner approved that Orbit no longer lists: its own line, never the all-clear.
  expect(leadSentence({agent:'running',needs:0,held:'Sent, not confirmed yet.'})[0]).toBe('Sent, not confirmed yet.');
  expect(leadSentence({agent:'running',needs:1,held:'x'})[0]).toBe('One thing needs you.');
  expect(leadSentence({agent:'running',needs:1})[0]).toBe('One thing needs you.');
  expect(leadSentence({agent:'running',needs:4})[0]).toBe('4 things need you.');
  // Not read yet: never a false all-clear.
  expect(leadSentence({agent:'running',needs:null})[0]).toBe('Checking your agent…');
  expect(leadSentence({agent:'paused',needs:0})).toEqual(['Your agent is paused.','It won’t open or add to positions until you resume it.']);
  expect(leadSentence({agent:'paused',needs:2})[1]).toBe('It won’t open or add to positions until you resume it. 2 things need you.');
  expect(leadSentence({agent:'running',needs:2,staleAt:'09:12 today'})).toEqual(['Orbit couldn’t read your wallets just now.','What you see is from 09:12 today, and something may be waiting for you. Orbit keeps trying.']);
  expect(leadSentence({agent:null,needs:null,down:true})).toEqual(['Orbit isn’t answering just now.','Nothing was changed. This page keeps trying.']);
  expect(leadSentence({agent:'running',needs:0,empty:true})[0]).toBe('Add money to get started.');
  expect(leadSentence({agent:null,needs:0,notSetUp:true})).toEqual(['Let’s finish setting up your agent.','A few steps, then it can start.']);
 });
});

describe('Overview lead while needs are being read',()=>{
 it('never says Nothing needs you before Orbit has answered',()=>{
  const html=renderToStaticMarkup(<HomeView {...props({needs:{server:null,page:[],failed:false}})}/>);
  expect(html).toContain('Checking your agent…');expect(html).not.toContain('Nothing needs you');
  expect(renderToStaticMarkup(<HomeView {...props()}/>)).toContain('Nothing needs you.');
 });
});

describe('Overview when Orbit could not check protection',()=>{
 it('neither a setup step nor a protection alarm for a finished wallet',()=>{
  const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
  const st={safe:scope.safe,batch_prerequisites:{machine:scope.safe,chain:scope.chain,safe_address:scope.address,execution_confirmed:true,local_root_active:true},recovery_backup:{required:true,saved_by_user:true},protection:{ready:false,chain:'base',status:'unknown',reason:'Your protection wallet’s balance couldn’t be read. Check again in a moment.'}} as unknown as OnboardingStatus;
  const r=overviewPageNeeds([scope],[st],false);
  expect(r.items).toEqual([]);expect(r.setupChain).toBeNull();
 });
});

describe('Overview portfolio card',()=>{
 it('groups by type (Tokens, Earning, Trading) and by network, colours fixed per entity',()=>{
  const s=portfolioSummary(two());
  expect(s.byType.map(p=>[p.key,p.label,p.color])).toEqual([['tokens','Tokens','var(--c1)'],['earning','Earning','var(--c4)']]);
  expect(s.byNetwork.map(p=>[p.label,p.color])).toEqual([['Base','var(--g1)'],['Ethereum','var(--g2)']]);
  const html=renderToStaticMarkup(<HomeView {...props()}/>);
  expect(html).toContain('Total value');expect(html).toContain('View portfolio');
 });
 it('one wallet chosen: the total is that wallet’s',()=>{
  const d=two(),scope={safe:'mainnet-safe',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
  const s=portfolioSummary(scopeDoc(d,scope));
  expect(s.total).toBe(10n**18n);
  const html=renderToStaticMarkup(<HomeView {...props({oneSafe:true,portfolio:{value:s,failed:false,retry:vi.fn()}})}/>);
  expect(html).toContain('$1.00');
 });
 it('the total matches Home’s headline, partial or not',()=>{
  for(const d of [two(),doc([safe({}),{safe:'eth-safe',error:'rpc down'}])]){
   const s=portfolioSummary(d),h=portfolioHeadline(d);
   expect(s.total===null?null:money(s.total,'USD')).toBe(h.value);
   expect(s.approximate).toBe(h.approximate);
  }
 });
 it('when the total is an estimate, By type and By network add up to it',()=>{
  const sum=(xs:{value:bigint}[])=>xs.reduce((a,x)=>a+x.value,0n);
  for(const d of [doc([safe({}),safe({...usdc('1'),accounting_basis:'unverified'} as unknown as Partial<PortfolioSnapshot>,'mainnet',1,'2')]),doc([safe({}),{safe:'eth-safe',error:'rpc down'}])]){
   const s=portfolioSummary(d);
   expect(s.approximate).toBe(true);
   expect(sum(s.byType)).toBe(s.total);
   expect(sum(s.byNetwork)).toBe(s.total);
  }
 });
 it('a partly priced loan still counts its priced side in both charts, so they reach the estimated total (review M1)',()=>{
  const sum=(xs:{value:bigint}[])=>xs.reduce((a,x)=>a+x.value,0n);
  const loan=safe({}),[col,debt]=loan.positions;
  loan.positions=[col,{...debt,value:null,exposure_raw:null} as unknown as typeof debt];
  for(const d of [doc([loan,{safe:'eth-safe',error:'rpc down'}])]){
   const s=portfolioSummary(d);
   expect(s.approximate).toBe(true);
   expect(sum(s.byType)).toBe(s.total);
   expect(sum(s.byNetwork)).toBe(s.total);
   expect(s.byType.find(p=>p.key==='earning')).toBeDefined();
  }
 });
 it('a loan that owes more than it holds lowers the total and never shows as a negative slice',()=>{
  const under=safe({}),[col,debt]=under.positions;
  under.positions=[{...col,value:'10'},{...debt,value:'21'}];
  const s=portfolioSummary(doc([under,{safe:'eth-safe',error:'rpc down'}]));
  expect(s.byType.every(p=>p.value>0n)).toBe(true);
  expect(s.byNetwork.every(p=>p.value>0n)).toBe(true);
 });
 it('since yesterday: shown with its note when every Safe has history, hidden when one can’t be read',()=>{
  const now=1_800_000_000,iso=(t:number)=>new Date(t*1000).toISOString();
  const read=(a:string,b:string)=>({series:[{ts:iso(now-86_400-600),nav:a},{ts:iso(now-1_200),nav:b}]});
  expect(sinceYesterday([read('100','150.5'),read('10','472')],now)).toBe(51250n*10n**16n);
  expect(sinceYesterday([read('100','150'),null],now)).toBeNull();
  expect(sinceYesterday([{series:[{ts:iso(now-1_200),nav:'1'}]}],now)).toBeNull();
  expect(sinceYesterday([],now)).toBeNull();
  const shown=renderToStaticMarkup(<HomeView {...props({since:61240n*10n**16n})}/>);
  expect(shown).toContain('<b>+$612.40</b> since yesterday');expect(shown).toContain('Deposits, withdrawals and moves between networks count too');
  expect(renderToStaticMarkup(<HomeView {...props({since:null})}/>)).not.toContain('since yesterday');
 });
 it('protection off is a quiet line that opens the same action; a loan says what is owned and owed',async()=>{
  const p=props({protection:'off',onProtection:vi.fn()});
  await act(async()=>{view=create(<HomeView {...p}/>);});
  const pill=view!.root.findByProps({'data-protection':'off'});
  expect(text(pill)).toBe('Protection off');
  // rc.2 E2E note 4: the agent chip never says plain "running" while nothing protects it.
  expect(renderToStaticMarkup(<HomeView {...p}/>)).toContain('Agent running without protection');
  expect(renderToStaticMarkup(<HomeView {...props()}/>)).not.toContain('without protection');
  await act(async()=>pill.props.onClick());
  expect(p.onProtection).toHaveBeenCalledTimes(1);
  const s=portfolioSummary(two());
  expect(renderToStaticMarkup(<PortfolioSummaryView summary={s} sub="x"/>)).toContain('You own $99.24 and owe <span class="v-neg">$21.00</span>.');
 });
 it('top holdings: the five largest, symbol and network, never the small balances line',()=>{
  const rows=topHoldingRows(portfolioSummary(two()));
  expect(rows).toHaveLength(5);
  expect(rows.slice(0,4).map(r=>[r.name,r.network])).toEqual([['SPCXc','Base'],['Leveraged ETH','Base'],['NVDAc','Base'],['GOOGLc','Base']]);
  expect(rows.some(r=>r.name==='Small balances')).toBe(false);
 });
});

describe('the on-chain pause card on Overview (review N3)',()=>{
 it('sits right under Needs you and above the portfolio',()=>{
  const need:NeedItem={id:'onchain:base-safe',kind:'signature',title:'Approve the lift on Base',since:T};
  const html=renderToStaticMarkup(<HomeView {...props({needs:{server:[need],page:[],failed:false},onchain:<section data-onchain-card="">On-chain pause</section>})}/>);
  const needs=html.indexOf('Approve the lift on Base'),card=html.indexOf('data-onchain-card'),portfolio=html.indexOf('Total value');
  expect(needs).toBeGreaterThan(-1);expect(card).toBeGreaterThan(needs);expect(portfolio).toBeGreaterThan(card);
 });
});

describe('Overview Needs you and the bell',()=>{
 const changes={id:'checkout_pending:base-safe',kind:'notice',title:'Finish approving your changes',since:T,network:'base',open:'changes',open_safe:'base-safe',technical:{revision:3,item_count:2}} as unknown as NeedItem;
 it('the checkout notice opens that Safe’s pending changes',async()=>{
  const onPage=vi.fn();
  await act(async()=>{view=create(<NeedsYouCard server={[changes]} page={[]} onPage={onPage} onChanged={vi.fn()}/>);});
  await act(async()=>view!.root.findAllByType('button').find(b=>text(b)==='Review changes')!.props.onClick());
  expect(onPage).toHaveBeenCalledWith({kind:'open',to:'changes',safe:'base-safe'});
 });
 it('the bell lists every item and each opens what fixes it',()=>{
  const onPage=vi.fn(),onOverview=vi.fn();
  const review={id:'review:x',kind:'review',title:'Swap',since:T,review:{id:'x',mode:'explicit_approval',expires_unix:T+60}} as NeedItem;
  const list=bellNeeds([review,changes],[{id:'setup',title:'Finish setting up your agent',action:{label:'Continue setup',to:{kind:'setup'}}}],onPage,onOverview);
  expect(list.map(n=>n.title)).toEqual(['Swap','Finish approving your changes','Finish setting up your agent']);
  list.forEach(n=>n.onOpen());
  expect(onOverview).toHaveBeenCalledTimes(1);
  expect(onPage).toHaveBeenCalledWith({kind:'open',to:'changes',safe:'base-safe'});expect(onPage).toHaveBeenCalledWith({kind:'setup'});
 });
});

describe('a Safe change waiting in Activity has no review button',()=>{
 it('checkout: entries never offer Review; an agent review still does',()=>{
  const waiting=entry('checkout:rev-1','waiting' as TimelineEntry['category'],{review_id:'rev-1',title:'Approve in your Base Safe app'});
  const agentReview=entry('review:r-2','check' as TimelineEntry['category'],{review_id:'r-2',title:'Swap 300 USDC'});
  expect(reviewable(waiting)).toBe(false);expect(reviewable(agentReview)).toBe(true);
  const drawer=(e:TimelineEntry)=>renderToStaticMarkup(<ActivityDrawer entry={e} onClose={()=>{}} onReview={()=>{}} onClear={async()=>{}}/>);
  expect(drawer(waiting)).not.toMatch(/>Review</);expect(drawer(waiting)).not.toMatch(/Approve<|Reject</);
  expect(drawer(agentReview)).toMatch(/>Review</);
 });
});

describe('Activity',()=>{
 const entries=[entry('execution:w','waiting',{review_id:'r'}),entry('execution:d','done'),entry('execution:s','stopped'),entry('operation:f','failed'),entry('event:p','payment',{title:'Paid for Pro',line:'Payment'}),entry('event:MandateActivated:0x:1','info',{title:'Your new limits are on',line:'Info'}),entry('operation:g','progress',{line:'In progress'}),unmatched];
 it('filters: Needs a look (with its count), Done, Stopped or failed, Payments, Safe changes',()=>{
  const ids=(f:Parameters<typeof activityMatches>[1])=>entries.filter(e=>activityMatches(e,f)).map(e=>e.id);
  expect(ids('all')).toHaveLength(8);
  expect(ids('check')).toEqual([unmatched.id]);
  expect(ids('done')).toEqual(['execution:d']);expect(ids('stopped')).toEqual(['execution:s','operation:f']);
  expect(ids('payments')).toEqual(['event:p']);expect(ids('safe')).toEqual(['event:MandateActivated:0x:1']);
  expect(activityFilters(entries).map(f=>f.label)).toEqual(['All','Needs a look (1)','Done','Stopped or failed','Payments','Wallet changes']);
 });
 it('a change no Orbit action made is never hidden: under All and under Needs a look, with its own pill',()=>{
  expect(activityStatus(unmatched)).toEqual({status:'check',label:'Needs a look'});
  expect(activityStatus(entries[6])).toEqual({status:'progress',label:'In progress'});
  expect(activityStatus(entries[0])).toEqual({status:'waiting',label:'Waiting for you'});
  for(const filter of ['all','check'] as const){
   const html=renderToStaticMarkup(<ActivityView entries={entries} complete failed={false} filter={filter} onFilter={vi.fn()} onRetry={vi.fn()} onReview={vi.fn()} onClear={async()=>{}}/>);
   expect(html).toContain('no matching Orbit action');expect(html).toContain('Needs a look');
  }
  // For one Safe, an unmatched change on that Safe's network stays.
  expect(entriesFor([unmatched],{safe:'mainnet-safe',chain:'mainnet',chainId:1,address:'0x'}).map(e=>e.id)).toEqual([unmatched.id]);
 });
 it('groups by day, and a row opens its details in place with the explorer link; a waiting one is on top with Review',async()=>{
  const onReview=vi.fn();
  const rows=[entry('execution:a','done',{title:'Swapped 1,500 USDC',technical:{transaction:'https://basescan.org/tx/0x1',requested_by:'agent',safe:'base-safe'}}),entry('execution:w','waiting',{title:'Swap 300 USDC',review_id:'r',line:'Waiting for you · above your review line'})];
  await act(async()=>{view=create(<ActivityView entries={rows} complete failed={false} filter="all" onFilter={vi.fn()} onRetry={vi.fn()} onReview={onReview} onClear={async()=>{}} names={{rows:[{name:'base-safe',display_name:null,chain:'base'}]}}/>);});
  const page=JSON.stringify(view!.toJSON());
  expect(page).toContain('Today');expect(page.indexOf('Waiting for you')).toBeLessThan(page.indexOf('Swapped 1,500 USDC'));
  const open=(id:string)=>act(async()=>view!.root.findAll(n=>n.type==='button'&&n.props.className==='v-rh'&&n.parent?.props['data-row']===id)[0].props.onClick());
  await open('execution:a');
  const details=view!.root.findByProps({'data-activity-details':true});
  const body=text(details);
  for(const t of ['Wallet','Base wallet','Done by','Your agent','View on block explorer'])expect(body).toContain(t);
  expect(details.findAllByType('a').map(a=>a.props.href)).toContain('https://basescan.org/tx/0x1');
  await open('execution:a');
  expect(view!.root.findAllByProps({'data-activity-details':true})).toHaveLength(0);
  await open('execution:w');
  await act(async()=>view!.root.findByProps({'data-activity-details':true}).findAllByType('button').find(b=>text(b)==='Review')!.props.onClick());
  expect(onReview).toHaveBeenCalledTimes(1);
 });
 it('offers Show earlier and says a failed read plainly',()=>{
  expect(renderToStaticMarkup(<ActivityView entries={entries} complete failed={false} filter="all" onFilter={vi.fn()} onRetry={vi.fn()} onEarlier={vi.fn()} onReview={vi.fn()} onClear={async()=>{}}/>)).toContain('Show earlier');
  expect(renderToStaticMarkup(<ActivityView entries={null} complete failed filter="all" onFilter={vi.fn()} onRetry={vi.fn()} onReview={vi.fn()} onClear={async()=>{}}/>)).toContain('Couldn’t load your activity just now.');
 });
});

describe('Portfolio',()=>{
 it('a Safe that couldn’t be read is named on Overview and Portfolio, and the total says it leaves it out',()=>{
  const d=doc([safe({}),{safe:'eth-safe',error:'rpc down'}]);
  const rows=[{name:'base-safe',display_name:null,chain:'base'},{name:'eth-safe',display_name:null,chain:'mainnet'}];
  const s=portfolioSummary(d,rows);
  expect(s.missing).toEqual([{short:'Ethereum',label:'Ethereum wallet'}]);
  const page=renderToStaticMarkup(<PortfolioSummaryView summary={s} sub="x"/>);
  expect(page).toContain('Your Ethereum wallet couldn’t be read just now, so it’s left out of the total.');
  expect(page).toContain('<span class="drawn-glyph" data-glyph="approx">≈</span> $77.24');
  const home=renderToStaticMarkup(<HomeView {...props({portfolio:{value:s,failed:false,retry:vi.fn()}})}/>);
  expect(home).toContain('Your Ethereum wallet couldn’t be read just now, so it’s left out of the total.');
  expect(home).toContain('<span class="drawn-glyph" data-glyph="approx">≈</span> $77.24');
  expect(home).not.toContain('Some of your wallets');expect(page).not.toContain('Some of your wallets');
  // The owner's own name for a Safe, and an unreadable Hyperliquid account, are named too.
  expect(portfolioSummary(d,[{name:'eth-safe',display_name:'Savings',chain:'mainnet'}]).missing).toEqual([{short:'Savings',label:'Savings wallet'}]);
  const core={...doc([safe({})]),core_accounts:[{safe:'hyper',safe_address:'0x'+'2'.repeat(40),chain_id:999,source:'x',issues:['unavailable'],accounts:[]}]} as unknown as GlobalPortfolioSnapshot;
  const c=portfolioSummary(core);
  expect(c.missing).toEqual([{short:'Hyperliquid',label:'Hyperliquid account'}]);
  expect(renderToStaticMarkup(<PortfolioSummaryView summary={c} sub="x"/>)).toContain('Your Hyperliquid account couldn’t be read just now, so it’s left out of the total.');
 });
 it('one line per asset, with where it is, the loan with its two sides',()=>{
  const html=renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(two())} sub="Everything across your 2 Safes."/>);
  for(const t of ['Total value','$78.24','What you hold','Holdings','Largest holding','By type','By network','Asset','Protocol','Position','Network','Value','Share','Leveraged ETH','Collateral $40 · Borrowed -$21','In your wallet','In 2 places'])expect(html).toContain(t);
  // USDC on two networks is one line that opens to each place.
  expect(html.match(/<b>USDC<\/b>/g)?.length).toBe(1);
  expect(html).not.toContain('class="b-key"');
 });
 it('a wallet that couldn’t be read is said, never shown as empty or $0',()=>{
  const one=portfolioSummary(doc([safe({nav:{amount:'19.13',currency:'USD',decimals:6},idle_balances:[]})]));
  expect(one.groups.map(g=>g.label)).toEqual(['Earning']);
  const bad=portfolioSummary({safes:[{safe:'base-safe',error:'rpc down'}],global:{warnings:[]}} as unknown as GlobalPortfolioSnapshot);
  const badHtml=renderToStaticMarkup(<PortfolioSummaryView summary={bad} sub="x"/>);
  expect(bad.unreadable).toBe(true);expect(badHtml).toContain('Your wallet couldn’t be read just now, so it’s left out of the total.');expect(badHtml).toContain('Not available');expect(badHtml).not.toContain('Nothing here yet');expect(badHtml).not.toContain('$0');
 });
 it('a small balance counts in the totals and shows as one Small balances line',()=>{
  const s=safe({});
  s.idle_balances=[...s.idle_balances,{token:'DUST',amount:'0.13',address:'0x'+'6'.repeat(40),value:'0.13',quantity_unit:'DUST'}];
  s.nav={...s.nav,amount:'77.37'};
  const sum=portfolioSummary(doc([s]));
  expect(sum.total).toBe(7737n*10n**16n);
  expect(sum.groups.find(g=>g.kind==='tokens')?.rows.find(r=>r.name==='Small balances')?.value).toBe(13n*10n**16n);
 });
 it('a transfer between networks is shown, not counted',()=>{
  const s=safe({bridges_in_flight:[{op_id:'op-1',dest_chain:'mainnet',dest_chain_id:1,state:'sent',value_raw:'1500000000'}]});
  const sum=portfolioSummary(doc([s]));
  expect(sum.moving).toEqual({count:1,value:1500n*10n**18n});
  expect(sum.groups.flatMap(g=>g.rows).some(r=>/Bridge/.test(r.name))).toBe(false);
  expect(renderToStaticMarkup(<PortfolioSummaryView summary={sum} doc={doc([s])} sub="x"/>)).toContain('On its way to Ethereum');
 });
 it('the Hyperliquid account shows its open positions as profit or loss lines',()=>{
  const now=Date.now(),fresh={observed_at_ms:now-60_000,source_time_ms:null,freshness:'fresh'};
  const quote={quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'};
  const account={account:{address:'0x'+'2'.repeat(40),kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:quote,
   spot:{rows:[],complete:true,issues:[],provenance:fresh},
   native_perps:{positions:{rows:[{coin:'ETH',signed_size:'-1.5',notional_usd:'4500.0',entry_price_usd:'3000',unrealized_pnl_usd:'-55.00'}],complete:true,issues:[],provenance:{...fresh,source_time_ms:1}},reported_equity_usd:'1.0',withdrawable_usd:'1.0',margin_used_usd:'0.5'}};
  const d={...doc([safe({})]),core_accounts:[{safe:'hyper',safe_address:'0x'+'2'.repeat(40),chain_id:999,source:'x',issues:[],accounts:[account]}]} as unknown as GlobalPortfolioSnapshot;
  const sum=portfolioSummary(d);
  const trading=sum.groups.find(g=>g.kind==='trading')!;
  expect(trading.rows[0].name).toBe('Hyperliquid account');expect(trading.rows[0].network).toBe('Hyperliquid');
  const html=renderToStaticMarkup(<PortfolioSummaryView summary={sum} sub="x"/>);
  expect(html).toContain('Hyperliquid account');expect(html).toContain('Short 1.5 ETH · Loss -$55.00');
 });

 it('each perp position shows its leverage, margin and liquidation, with its open orders under it in Orbit\'s words',()=>{
  const now=Date.now(),fresh={observed_at_ms:now-60_000,source_time_ms:null,freshness:'fresh'};
  const quote={quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'};
  const perp=(coin:string)=>({kind:'perp',dex:null,name:coin});
  const order=(words:string,coin:string|null,side='buy',children:unknown[]=[])=>({words,...(coin?{order:{coin,market:perp(coin),oid:1,side,size:'0',limit_price:'0',reduce_only:true,is_trigger:true,trigger_price:null,whole_position:true,children}}:{issue:'unreadable'})});
  const SL='Buy the position in ETH, only reduces, triggers when the price rises to 3300 USDC';
  const TP='Buy the position in ETH, only reduces, triggers when the price falls to 2700 USDC';
  const LIMIT='Buy 0.05 BTC at 90000 USDC',CHILD='Sell the position in BTC, only reduces, triggers when the price falls to 85000 USDC';
  const LONELY='Sell 3 SOL at 260 USDC',UNREAD="Orbit can't read this order";
  const account={account:{address:'0x'+'2'.repeat(40),kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:quote,
   spot:{rows:[],complete:true,issues:[],provenance:fresh},
   native_perps:{positions:{rows:[
    {coin:'ETH',signed_size:'-1.5',notional_usd:'4500.0',entry_price_usd:'3000',unrealized_pnl_usd:'-55.00',leverage:{type:'cross',value:3},margin_used_usd:'1500.00',liquidation_price_usd:'3950.5',mark_price_usd:'3036.6'},
    {coin:'BTC',signed_size:'0.1',notional_usd:'9500.0',entry_price_usd:'92000',unrealized_pnl_usd:'120.00',leverage:{type:'isolated',value:5},margin_used_usd:'1900.00',liquidation_price_usd:null},
   ],complete:true,issues:[],provenance:{...fresh,source_time_ms:1}},reported_equity_usd:'5000.0',withdrawable_usd:'1600.0',margin_used_usd:'3400.0'},
   open_orders:{rows:[order(SL,'ETH'),order(TP,'ETH'),order(LIMIT,'BTC','buy',[order(CHILD,'BTC','sell')]),order(LONELY,'SOL','sell'),order(UNREAD,null)],complete:true,issues:[],provenance:fresh}};
  const d={...doc([safe({})]),core_accounts:[{safe:'hyper',safe_address:'0x'+'2'.repeat(40),chain_id:999,source:'x',issues:[],accounts:[account]}]} as unknown as GlobalPortfolioSnapshot;
  const html=renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(d)} sub="x"/>).replace(/&#x27;/g,"'");
  // One element per line; each open order sits indented (b-order) under its position.
  const block=[...html.matchAll(/<td class="b-wide">[^<]*<small>(.*?)<\/small><\/td>/g)].map(m=>m[1]).find(t=>t.includes('Short 1.5 ETH'))!;
  const lines=[...block.matchAll(/<span class="(b-line(?: b-order)?)">([^<]*)<\/span>/g)].map(m=>(m[1].includes('b-order')?'  ':'')+m[2]);
  expect(lines).toEqual([
   'Long 0.1 BTC · Isolated 5× · Profit +$120.00','Margin $1,900.00','  '+LIMIT,'  '+CHILD,
   'Short 1.5 ETH · Cross 3× · Loss -$55.00','Margin $1,500.00 · Liquidation $3,950.50','  '+SL,'  '+TP,
   '  '+LONELY,'  '+UNREAD,
  ]);
  // Nothing on the page names an order: no stop-loss or take-profit label is made up here.
  expect(html).not.toMatch(/Stop-loss|Take-profit/);
 });
});

// E2E D6 (overnight): "Nothing needs you." sat above "Approve spending" while setup was unfinished. The lead follows the
// setup card: while it shows, the lead says setup isn't finished.
it('never says nothing needs you while setup is unfinished',()=>{
  const [lead,rest]=leadSentence({agent:'running',needs:0,setupUnfinished:true});
  expect(lead).toBe('Let’s finish setting up your agent.');
  expect(rest).not.toContain('Nothing needs you');
});
// E2E r3 item 6: on a wallet whose steps Orbit can't list, the lead said "The next step is below." over nothing.
it('the setup card always offers a way to continue',async()=>{
  const {HomeSetupView}=await import('./HomeSetup');
  const {renderToStaticMarkup}=await import('react-dom/server');
  const html=renderToStaticMarkup(<HomeSetupView steps={[]} onContinue={()=>{}}/>);
  expect(html).toContain('Continue setup');
});
// Overnight ruling (bell and badge): an unfinished setup is a Needs-you item in the bell even while Overview shows its
// card, and the badge reads "Setting up" while any wallet's setup is open.
it('keeps the setup item for the bell, and the badge reads Setting up',async()=>{
  const {AgentStatus}=await import('./OwnerShell');
  const {renderToStaticMarkup}=await import('react-dom/server');
  const agent={state:'running',busy:false,resume:()=>{},requestPause:()=>{}} as never;
  expect(renderToStaticMarkup(<AgentStatus agent={agent} settingUp/>)).toContain('Setting up');
  expect(renderToStaticMarkup(<AgentStatus agent={agent}/>)).toContain('Agent running');
  const {items}=overviewPageNeeds([],null,true,'base',true);
  expect(items.some(i=>i.id==='setup'||i.id.startsWith('setup:'))).toBe(true);
});
// E2E r6 items 3/4: a finished setup with only the backup unsaved is not "setup": Overview leads normally and asks to
// save the backup, the badge reads as running.
it('a backup-only wallet asks to save the backup, not to finish setup',()=>{
  const scope={safe:'s',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
  const p={machine:'s',chain:'base',safe_address:scope.address,execution_confirmed:true,local_root_active:true};
  const status={safe:'s',batch_prerequisites:p,protection:{ready:true,chain:'base'},recovery_backup:{required:true,saved_by_user:false}} as never;
  const {items,setupChain}=overviewPageNeeds([scope],[status],false,null,true);
  expect(setupChain).toBeNull();
  expect(items.map(i=>i.title)).toEqual(['Save your backup']);
  expect(items[0].action?.to).toEqual({kind:'open',to:'recovery',scope});
});
it('the console offers Save your backup, not Resume setup, when only the backup is open (C5)',async()=>{
  const src=(await import('node:fs')).readFileSync(new URL('./Console.tsx',import.meta.url),'utf8');
  expect(src.match(/openSetupStep\(setupStatus,scope\)==='backup'\?<button[^>]*>Save your backup<\/button>|openSetupStep\(setupStatus,scope\)==='backup'\?<button[^>]*onClick=\{\(\)=>open\('recovery'\)\}>Save your backup/g)?.length).toBe(2);
});

describe('Overview keeps a review the owner approved',()=>{
 it('the card and its line stay when Orbit’s list drops the review mid-approve and after a 200 pending',async()=>{
  if(typeof window==='undefined')vi.stubGlobal('window',new EventTarget());
  const review={id:'review:r9',kind:'review',title:'Buy BTC perpetual (USDC margin) · market order',detail:'Above your review line of $100.00 a day',network:'hyperevm',since:T,review:{id:'r9',mode:'explicit_approval',expires_unix:T+3600}} as NeedItem;
  let answer:(v:unknown)=>void=()=>{};
  vi.mocked(decideReview).mockReturnValue(new Promise(r=>{answer=r;}) as never);
  const flush=async()=>{for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});};
  await act(async()=>{view=create(<HomeView {...props({needs:{server:[review],page:[],failed:false}})}/>);});
  const h1=()=>text(view!.root.findByType('h1'));
  expect(h1()).toBe('One thing needs you.');
  expect(text(view!.root)).toContain('Waits for you until');
  await act(async()=>{view!.root.findAllByType('button').find(b=>text(b)==='Approve')!.props.onClick();});
  await act(async()=>{window.dispatchEvent(new CustomEvent(OWNER_SIGNED_EVENT,{detail:{path:'/api/confirmations/r9/approve'}}));});
  // Orbit's next read no longer lists it: the card stays, still approving.
  await act(async()=>{view!.update(<HomeView {...props({needs:{server:[],page:[],failed:false}})}/>);}); await flush();
  expect(text(view!.root)).toContain('Buy BTC perpetual');
  expect(text(view!.root)).toContain(REVIEW_SENDING);
  // Approved and sending: it no longer waits for the owner, and the heading never says nothing needs them above it.
  expect(text(view!.root)).not.toContain('Waits for you until');
  expect(h1()).toBe(REVIEW_SENDING);
  await act(async()=>{answer({approved:true,result:{status:'pending'}});}); await flush();
  await act(async()=>{view!.update(<HomeView {...props({needs:{server:[],page:[],failed:false}})}/>);}); await flush();
  expect(text(view!.root)).toContain('Buy BTC perpetual');
  expect(text(view!.root)).toContain(REVIEW_SENT_UNCONFIRMED);
  expect(text(view!.root)).not.toContain('Waits for you until');
  expect(h1()).toBe(REVIEW_SENT_UNCONFIRMED);
  expect(text(view!.root)).not.toContain('Nothing needs you.');
  expect(view!.root.findAllByType('button').map(text)).not.toContain('Approve');
 });
});
