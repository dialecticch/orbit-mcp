// A connected wallet Orbit can't confirm as the user's: no screen gives its address as a place to send
// money, asks for money for it, or leads into a setup that can't be finished.
import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
import type {OnboardingStatus} from '../api';
import {HomeView,leadSentence,overviewPageNeeds,type HomeViewProps} from './HomePage';
import {PortfolioSummaryView} from './PortfolioPage';
import {scopeForSafe} from './ownerShellModel';
import type {PortfolioSummary} from './overviewModel';

const address='0x'+'4'.repeat(40);
const row={name:'base-safe',chain:'base',safe:address,module:'0x'+'5'.repeat(40),default_context:true};
const networks=[{chain:'base',chain_id:8453}];
const mine=scopeForSafe(row,networks)!,other=scopeForSafe({...row,ownership_not_confirmed:true},networks)!;
const nothing={total:0n,groups:[],missing:[],unpricedNames:[],noTotal:false,leftOut:[],transfers:[],unreadable:false,approximate:false,own:null,owe:null} as unknown as PortfolioSummary;
const home=(extra:Partial<HomeViewProps>)=>renderToStaticMarkup(<HomeView portfolio={{value:nothing,failed:false,retry:vi.fn()}} activity={{entries:[],failed:false,retry:vi.fn()}} needs={{server:[],page:[],failed:false}}
 agent={{state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()}} protection={null} onNeed={vi.fn()} onOpen={vi.fn()} onChanged={vi.fn()} {...extra}/>);

describe('a connected wallet Orbit can’t confirm',()=>{
 it('is known as such wherever the page has its scope; every other wallet is unchanged',()=>{
  expect(other.notConfirmed).toBe(true);
  expect(mine).toEqual({safe:'base-safe',chain:'base',chainId:8453,address});
 });
 it('Overview doesn’t ask for money when it is the only wallet, and still does for another',()=>{
  expect(home({wallets:[],unconfirmed:true})).not.toContain('Add money');
  expect(home({wallets:[],unconfirmed:true})).not.toContain('Send USDC');
  expect(home({wallets:[{scope:mine,name:'Base'}]})).toContain('Add money to get started.');
  expect(home({wallets:[{scope:mine,name:'Base'}],unconfirmed:true})).toContain('Add money to get started.');
  expect(leadSentence({agent:'running',needs:0,empty:false})[0]).toBe('Nothing needs you.');
 });
 it('leads into no setup, where another unfinished wallet does',()=>{
  const status={ready:false,stages:[],disposition:'ownership_not_confirmed'} as unknown as OnboardingStatus;
  expect(overviewPageNeeds([other],[status],false,null,true)).toMatchObject({items:[],setupChain:null});
  expect(overviewPageNeeds([mine],[status],false,null,true).setupChain).toBe('base');
 });
 it('an empty Portfolio lists only the wallets it is given',()=>{
  const at=(wallets:{scope:typeof mine;name:string}[])=>renderToStaticMarkup(<PortfolioSummaryView {...{summary:nothing,sub:'',doc:null} as unknown as Parameters<typeof PortfolioSummaryView>[0]} wallets={wallets}/>);
  expect(at([{scope:mine,name:'Base'}])).toContain('Your wallets');
  expect(at([])).not.toContain('Your wallets');
 });
});
