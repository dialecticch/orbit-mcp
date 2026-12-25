// Overview and Portfolio: the read states (saved value with its time,
// a stale wallet, Orbit not answering), the protection line, value history, and the holdings card.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,describe,expect,it,vi} from 'vitest';
import type {ProtectionNetwork} from '../api';
import {consoleCall} from '../api';
import {approvedPortfolio} from './__fixtures__/portfolio';
import type {GlobalPortfolioSnapshot,PortfolioSnapshot} from './portfolioModel';
import {portfolioSummary} from './overviewModel';
import {HomeView,type HomeViewProps} from './HomePage';
import {PortfolioPage,PortfolioSummaryView,shortFeeAmount} from './PortfolioPage';
import {NeedsYouCard} from './NeedsYouCard';
import {RANGES,drawable,fromTotal,fromWallets} from './valueHistory';
import real from './fixtures/valueHistory.json';
import {atText,protectionLine,readAt,staleWallets} from './readState';
import {holdingsView} from './holdingsView';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),decideReview:vi.fn()}));

const NOW=Math.floor(Date.now()/1000);
const safe=(over:Partial<PortfolioSnapshot>={},chain='base',id=8453,addr='1'):PortfolioSnapshot=>({...structuredClone(approvedPortfolio),safe:`${chain}-safe`,chain,chain_id:id,safe_address:'0x'+addr.repeat(40),accounting_basis:'oracle_reference_usd',as_of:new Date(NOW*1000).toISOString(),...over} as PortfolioSnapshot);
const doc=(safes:(PortfolioSnapshot|{safe:string;error:string})[],more:Partial<GlobalPortfolioSnapshot>={}):GlobalPortfolioSnapshot=>({safes,global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[]},warnings:[]},...more} as unknown as GlobalPortfolioSnapshot);
const agent={state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()} as HomeViewProps['agent'];
const props=(over:Partial<HomeViewProps>={}):HomeViewProps=>({portfolio:{value:portfolioSummary(doc([safe()])),failed:false,retry:vi.fn()},activity:{entries:[],failed:false,retry:vi.fn()},
 needs:{server:[],page:[],failed:false},agent,protection:'on',onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn(),...over});
type Node=ReactTestRenderer['root'];
const text=(node:Node):string=>node.children.map(c=>typeof c==='string'?c:text(c as Node)).join('');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});

describe('a holding without a price',()=>{
 const token=(name:string,amount:string)=>({token:name,address:'0x'+(name==='wstETH'?'c':'d').repeat(40),amount,quantity_unit:name,registered_in:'feed_only',pricing_issue:{code:'pricing_error',reason:'no data'}}) as unknown as PortfolioSnapshot['idle_balances'][number];
 const both=(d:GlobalPortfolioSnapshot)=>{const s=portfolioSummary(d);return [renderToStaticMarkup(<HomeView {...props({portfolio:{value:s,failed:false,retry:vi.fn()}})}/>),renderToStaticMarkup(<PortfolioSummaryView summary={s} sub="" doc={d} asOf={null} old={null} busy={false} onRefresh={vi.fn()}/>)];};
 const plus=(...t:ReturnType<typeof token>[])=>{const x=safe();return doc([{...x,idle_balances:[...x.idle_balances,...t]}]);};
 it('is named on both pages, and the rest still counts',()=>{
  for(const html of both(plus(token('wstETH','0.40')))){
   expect(html).toContain('wstETH has no price just now, so it isn’t in the total.');expect(html).not.toContain('Some holdings couldn’t be priced');expect(html).toContain('≈');
  }
  for(const html of both(plus(token('wstETH','0.40'),token('cbETH','1'))))expect(html).toContain('cbETH and wstETH have no price just now, so they aren’t in the total.');
 });
 it('nothing held of it: not named',()=>{for(const html of both(plus(token('wstETH','0.00'))))expect(html).not.toContain('wstETH');});
 it('the only thing held: never "Nothing here yet"',()=>{
  const d=doc([{...safe(),positions:[],idle_balances:[token('wstETH','0.40')]}]);
  for(const html of both(d)){expect(html).toContain('wstETH has no price just now');expect(html).not.toContain('Nothing here yet');expect(html).not.toContain('Add money to get started');expect(html).not.toContain('$0.00');}
 });
});

describe('when something was read',()=>{
 it('says the time the way the drafts do',()=>{
  const today=new Date();today.setHours(9,12,0,0);
  // The clock follows the owner's locale (09:12 or 09:12 AM).
  expect(atText(today.getTime()/1000,today.getTime()+3_600_000)).toMatch(/^09:12( AM)? today$/);
  const yesterday=new Date(today.getTime()-86_400_000);
  expect(atText(yesterday.getTime()/1000,today.getTime())).toMatch(/^yesterday, 09:12( AM)?$/);
 });
 it('a stale wallet keeps its last value, named with its time; the document is as old as its oldest reading',()=>{
  const d=doc([safe(),safe({read:{status:'stale',observed_at:NOW-7200,reason:'rpc_timeout'}},'mainnet',1,'2')]);
  expect(staleWallets(d)).toEqual([{network:'Ethereum',at:NOW-7200}]);
  expect(readAt(d)).toBe(NOW-7200);
  expect(staleWallets(doc([safe()]))).toEqual([]);
 });
});

describe('protection line',()=>{
 const net=(state:ProtectionNetwork['state'],over:Partial<ProtectionNetwork>={}):ProtectionNetwork=>({safe:'s',chain:'base',state,...over});
 it('Orbit’s own status first: on everywhere, off somewhere, or not checked',()=>{
  expect(protectionLine([net('on'),net('on')],null,1)).toEqual({state:'on',count:2});
  expect(protectionLine([net('on'),net('off')],'on',2)).toEqual({state:'off'});
  // Just turned off: the setup status says so first, and "Protection on" goes at once.
  expect(protectionLine([net('on'),net('on')],'off',2)).toEqual({state:'off'});
  expect(protectionLine([net('on')],'unread',1)).toEqual({state:'on',count:1});
  expect(protectionLine([net('on'),net('needs_restart',{reason:'Protection stopped.'})],'on',2)).toEqual({state:'off'});
  expect(protectionLine([net('on'),net('unknown')],'on',2)).toEqual({state:'unread'});
  expect(protectionLine([net('on',{read:{status:'unread',observed_at:null}})],'on',1)).toEqual({state:'unread'});
  // Turning on: nothing to say yet.
  expect(protectionLine([net('catching_up')],'on',1)).toBeNull();
 });
 it('without it, the setup status the page reads',()=>{
  expect(protectionLine(null,'on',3)).toEqual({state:'on',count:3});
  expect(protectionLine(undefined,'unread',3)).toEqual({state:'unread'});
  expect(protectionLine([],null,3)).toBeNull();
 });
 it('reads “Protection on, N wallets” on all chains, and an unread one asks to try again',async()=>{
  expect(renderToStaticMarkup(<HomeView {...props({safeCount:3})}/>)).toContain('Protection on, 3 wallets');
  expect(renderToStaticMarkup(<HomeView {...props({safeCount:3,oneSafe:true})}/>)).not.toContain('3 wallets');
  const p=props({protection:'unread',onProtectionRetry:vi.fn()});
  await act(async()=>{view=create(<HomeView {...p}/>);});
  expect(JSON.stringify(view!.toJSON())).toContain('Couldn’t check protection just now.');
  await act(async()=>view!.root.findAllByType('button').find(b=>text(b)==='Try again')!.props.onClick());
  expect(p.onProtectionRetry).toHaveBeenCalledTimes(1);
 });
 it('is left out where a card already says protection is off, and while Orbit isn’t answering',()=>{
  const card={id:'protection:base-safe',title:'Turn protection back on'};
  expect(renderToStaticMarkup(<HomeView {...props({protection:'off',needs:{server:[],page:[card],failed:false}})}/>)).not.toContain('data-protection');
  expect(renderToStaticMarkup(<HomeView {...props({portfolio:{value:null,failed:true,retry:vi.fn()},needs:{server:null,page:[],failed:true}})}/>)).not.toContain('data-protection');
 });
});

describe('value history',()=>{
 it('ranges fit what Orbit keeps: hourly up to a week, a day at a time beyond',()=>{
  expect(RANGES.map(r=>[r.label,r.resolution])).toEqual([['1 day','hourly'],['1 week','hourly'],['1 month','daily'],['All','daily']]);
 });
// `real` has the shape Orbit sends (checked against answers of a running Orbit): the readings in `series`, their count in `points`.
 it('reads Orbit’s history for one wallet: every reading, and the change since yesterday',()=>{
  const h=fromTotal(real.one)!;
  expect(h.points.map(p=>[p.value,p.partial])).toEqual([[70,false],[75,true],[77.24,false]]);
  expect(h.since).toBe(724n*10n**16n);expect(h.sinceNote).toBeNull();
  expect(fromTotal({...real.one,since_yesterday:{...real.one.since_yesterday,partial:true}})!.since).toBeNull();
  // An earlier Orbit's one-wallet answer leaves Hyperliquid out, and another currency isn't dollars: not the total.
  const {since_yesterday:_,...earlier}=real.one;expect(fromTotal(earlier)).toBeNull();
  expect(fromTotal({...real.one,currency:'WETH'})).toBeNull();
  expect(fromTotal(null)).toBeNull();expect(fromTotal({scope:'all',points:3})).toBeNull();
 });
 describe('Hyperliquid money that was counted the old way',()=>{
  const affected=real.all,NOTE=affected.since_yesterday.note;
  const unaffected={...affected,series:affected.series.map(p=>({...p,old_count:false})),since_yesterday:{change:'602.50',from_at:affected.series[0].at,partial:false,note:null}};
  // Read as if the last reading were now, so the caption is the same on any day.
  const homeOf=(h:NonNullable<ReturnType<typeof fromTotal>>)=>renderToStaticMarkup(<HomeView {...props({week:h.points,since:h.since,sinceNote:h.sinceNote})}/>);
  it('an affected account starts at its first corrected value and says why the change is missing',()=>{
   const shift=NOW-affected.to_unix,h=fromTotal({...affected,series:affected.series.map(p=>({...p,at:p.at+shift}))})!;
   // The two old values and the reading without a total are gone.
   expect(h.points.map(p=>p.value)).toEqual([1500,1501,1502.5]);expect(h.since).toBeNull();expect(h.sinceNote).toBe(NOTE);
   const home=homeOf(h);
   expect(home).toContain('b-spark');expect(home).toContain(NOTE);expect(home).toContain(`$1,500, ${atText(NOW-2*3_600)}`);
   for(const no of ['$900','$905','a week ago','since yesterday</','+$'])expect(home).not.toContain(no);
  });
  it('with fewer than two corrected values there is no line, only the total and the sentence',()=>{
   for(const n of [2,4]){
    const h=fromTotal({...affected,series:affected.series.slice(0,n)})!;expect(h.points).toHaveLength(n===4?1:0);expect(drawable(h)).toEqual([]);
    const home=homeOf(h);expect(home).not.toContain('b-spark');expect(home).toContain(NOTE);expect(home).toContain('data-total');
    const d=doc([safe()]),view={summary:portfolioSummary(d),sub:'',doc:d,points:h.points,since:h.since,sinceNote:h.sinceNote} as unknown as Parameters<typeof PortfolioSummaryView>[0];
    const page=renderToStaticMarkup(<PortfolioSummaryView {...view} range="week"/>);expect(page).toContain(NOTE);expect(page).not.toContain('$905');
    // Another range picked: the chart's own empty state, as for an account without history.
    expect(renderToStaticMarkup(<PortfolioSummaryView {...view} range="day"/>)).toBe(renderToStaticMarkup(<PortfolioSummaryView {...view} points={[]} range="day"/>));
   }
  });
  it('every other account keeps all its points and its change',()=>{
   const h=fromTotal(unaffected)!;
   expect(h.points.map(p=>p.value)).toEqual([900,905,1500,1501,1502.5]);expect(h.since).toBe(6025n*10n**17n);expect(h.sinceNote).toBeNull();
   // An Orbit that doesn't send the field.
   expect(fromTotal({...affected,series:affected.series.map(({at,total})=>({at,total}))})!.points).toHaveLength(5);
   expect(homeOf(h)).toContain('+$602.50');
  });
 });
 it('sums wallets only where every wallet has a reading; one missing wallet means no line',()=>{
  const iso=(t:number)=>new Date(t*1000).toISOString();
  const a={series:[{ts:iso(3600),nav:'1'},{ts:iso(7200),nav:'2'}]},b={series:[{ts:iso(7200),nav:'5'}]};
  expect(fromWallets([a,b],3600,10_000)!.points).toEqual([{at:7200,value:7,partial:false}]);
  expect(fromWallets([a,null],3600)).toBeNull();
  expect(drawable(fromWallets([a,b],3600,10_000))).toEqual([]);
  expect(drawable(fromWallets([a],3600,10_000))).toHaveLength(2);
 });
 it('Overview draws the week only with two readings or more',()=>{
  const week=[{at:NOW-7*86_400,value:70,partial:false},{at:NOW,value:77.24,partial:false}];
  const html=renderToStaticMarkup(<HomeView {...props({week})}/>);
  expect(html).toContain('$70 a week ago');expect(html).toContain('b-spark');
  expect(renderToStaticMarkup(<HomeView {...props({week:week.slice(1)})}/>)).not.toContain('b-spark');
 });
});

describe('Overview when reads fail',()=>{
 it('the saved total shows with its time, and Try again',()=>{
  const html=renderToStaticMarkup(<HomeView {...props({portfolio:{value:portfolioSummary(doc([safe()])),failed:true,retry:vi.fn(),old:'09:12 today'}})}/>);
  expect(html).toContain('Couldn’t read your balances just now. This is the last known value, from 09:12 today.');
  expect(html).toContain('$77.24');expect(html).toContain('>Try again<');
 });
 it('a stale wallet is counted at its last value, said by name, and the total is marked about',()=>{
  const html=renderToStaticMarkup(<HomeView {...props({portfolio:{value:portfolioSummary(doc([safe()])),failed:false,retry:vi.fn(),stale:[{network:'HyperEVM',at:'08:40 today'}]}})}/>);
  expect(html).toContain('Couldn’t read HyperEVM just now. Its last known value is counted, from 08:40 today.');
  expect(html).toContain('<span class="drawn-glyph" data-glyph="approx">≈</span> $77.24');
 });
 it('while reading, a skeleton and a plain line; never a blank',()=>{
  const html=renderToStaticMarkup(<HomeView {...props({portfolio:{value:null,failed:false,retry:vi.fn()},activity:{entries:null,failed:false,retry:vi.fn()}})}/>);
  expect(html).toContain('Reading your balances…');expect(html).toContain('Reading your activity…');
 });
 it('with nothing held, each finished wallet shows where to send money',()=>{
  const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
  const p=props({portfolio:{value:portfolioSummary(doc([])),failed:false,retry:vi.fn()},wallets:[{scope,name:'Base'}]});
  const html=renderToStaticMarkup(<HomeView {...p}/>);
  expect(html).toContain('Add money to get started.');expect(html).toContain('$0.00');
  expect(html).toContain('Nothing here yet. When you add money to your wallet, it shows here.');
 });
});

describe('Needs you card',()=>{
 it('shows three, then Show N more; details stay behind a link',async()=>{
  const items=[1,2,3,4,5].map(n=>({id:`n${n}`,kind:'notice',title:`Thing ${n}`,since:NOW,open:'billing'}) as never);
  await act(async()=>{view=create(<NeedsYouCard server={items} page={[]} onPage={vi.fn()} onChanged={vi.fn()}/>);});
  const json=()=>JSON.stringify(view!.toJSON());
  expect(json()).toContain('Thing 3');expect(json()).not.toContain('Thing 4');
  await act(async()=>view!.root.findAllByType('button').find(b=>text(b)==='Show 2 more')!.props.onClick());
  expect(json()).toContain('Thing 5');expect(json()).toContain('Show fewer');
 });
});

describe('Portfolio',()=>{
 it('facts, by type and by network, and the holdings table without a colour key',()=>{
  const d=doc([safe(),safe({idle_balances:[{token:'USDC',amount:'1',address:'0x'+'5'.repeat(40),value:'1',quantity_unit:'USDC'}],positions:[],nav:{amount:'1',currency:'USD',decimals:6}} as never,'mainnet',1,'2')]);
  const v=holdingsView(portfolioSummary(d),d);
  expect(v.byKind.map(p=>p.label)).toEqual(['In your wallet','Earning']);
  expect(v.byNetwork.map(p=>p.label)).toEqual(['Base','Ethereum']);
  expect(v.largest?.symbol).toBe('SPCXc');
  const html=renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(d)} doc={d} sub="Everything you hold, on all networks." asOf="09:41 today" onRefresh={vi.fn()}/>);
  for(const t of ['Everything you hold, on all networks.','What you hold','As of 09:41 today','Refresh','Holdings','Largest holding','By type','By network'])expect(html).toContain(t);
  expect(html).not.toContain('b-key');
  // Parts Orbit doesn't send yet stay out.
  for(const t of ['Put to work','Idle cash','Wallets for network fees','Dollars','Stocks'])expect(html).not.toContain(t);
 });
 it('the range picker and the line show only once there is history',()=>{
  const s=portfolioSummary(doc([safe()]));
  expect(renderToStaticMarkup(<PortfolioSummaryView summary={s} sub="x" points={[]}/>)).not.toContain('radiogroup');
  const pts=[{at:NOW-86_400,value:70,partial:false},{at:NOW,value:77,partial:false}];
  const html=renderToStaticMarkup(<PortfolioSummaryView summary={s} sub="x" points={pts} since={5n*10n**18n}/>);
  for(const t of ['1 day','1 week','1 month','All','<b>+$5.00</b> since yesterday'])expect(html).toContain(t);
 });
 it('network-fee wallets show only when Orbit says whose they are',()=>{
  const d=doc([safe()],{gas_wallets:[{chain:'base',native:{symbol:'ETH',amount:'0.004'},role:'agent'}]});
  const html=renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(d)} doc={d} sub="x"/>);
  expect(html).toContain('Wallets for network fees');expect(html).toContain('0.004 ETH');
  const plain=doc([safe()],{gas_wallets:[{chain:'base',native:{symbol:'ETH',amount:'0.004'}}]});
  expect(renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(plain)} doc={plain} sub="x"/>)).not.toContain('Wallets for network fees');
 });
 it('a fee balance shows six decimals at most, never more than is there, with the exact amounts below',()=>{
  for(const [full,shown] of [['0.998342573991232263','0.998342'],['0.0015529999','0.001552'],['1.0000009','1'],['12.3400001','12.34'],['0.0000004','<0.000001'],['0.00000000','0'],['0.004','0.004'],['7','7'],['','']])expect(shortFeeAmount(full),full).toBe(shown);
  const wallets=(amount:string)=>doc([safe()],{gas_wallets:[{chain:'base',native:{symbol:'ETH',amount},role:'agent'},{chain:'mainnet',native:{symbol:'ETH',amount:'0.004'},role:'protection'}]});
  const page=(amount:string)=>{const d=wallets(amount);return renderToStaticMarkup(<PortfolioSummaryView summary={portfolioSummary(d)} doc={d} sub="x"/>);};
  const [table,exact]=page('0.998342573991232263').split('Exact amounts');
  expect(table).toContain('0.998342 ETH');expect(table).not.toContain('0.9983425');
  expect(exact).toContain('Base, agent’s wallet');expect(exact).toContain('0.998342573991232263 ETH');expect(exact).not.toContain('0.004 ETH');
  expect(page('0.5')).not.toContain('Exact amounts');
 });
 it('shows the saved reading first; a failed fresh read keeps it with its time and Try again',async()=>{
  let fail:(e:unknown)=>void=()=>{};
  vi.mocked(consoleCall).mockImplementation(((tool:string)=>tool==='get_portfolio'?new Promise((_,no)=>{fail=no;}):Promise.reject(new Error('no'))) as never);
  const saved=doc([safe({as_of:new Date((NOW-600)*1000).toISOString()})]);
  await act(async()=>{view=create(<PortfolioPage saved={saved} safeCount={1}/>);});
  expect(JSON.stringify(view!.toJSON())).toContain('$77.24');
  await act(async()=>fail(new Error('HTTP 504 upstream')));
  const json=JSON.stringify(view!.toJSON());
  expect(json).toContain('Couldn’t read your balances just now. This is the last known value, from');
  expect(json).not.toContain('504');expect(json).toContain('Try again');
 });
 it('with nothing saved and a failed read, says so plainly with Try again',async()=>{
  vi.mocked(consoleCall).mockRejectedValue(new Error('HTTP 500'));
  await act(async()=>{view=create(<PortfolioPage safeCount={1}/>);});
  const json=JSON.stringify(view!.toJSON());
  expect(json).toContain('Couldn’t load your portfolio just now.');expect(json).toContain('Try again');expect(json).not.toContain('500');
 });
});
