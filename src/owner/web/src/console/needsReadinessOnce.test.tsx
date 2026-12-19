// The server's readiness line and a page item for the same wallet and the same fact were both listed on
// Overview (harness, 19 Dec, 0.1.18): backup not saved, protection needs fees, protection not running.
// Only the page item stays then; every other readiness line shows as before.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {consoleCall,getOnchain,type NeedItem,type OnboardingStatus} from '../api';
import {HomePage} from './HomePage';
import {protectionNeeds,readinessKey,withoutCoveredReadiness} from './homeModel';
import type {SafeScope} from './ownerNavigation';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getOnchain:vi.fn(),consoleCall:vi.fn()}));
vi.mock('./homeReads',async original=>({...await original<typeof import('./homeReads')>(),useDayHistories:()=>({value:null,failed:false,retry:()=>{}})}));
vi.mock('../wizard/FundingPlanCard',async original=>({...await original<typeof import('../wizard/FundingPlanCard')>(),useFundingPlanRunner:()=>{}}));

// The server's words, as seen on the page.
const BACKUP='Your setup page will ask you to save your recovery backup. Keep it somewhere safe, like a password manager.';
const FEES='Your guardian needs a little gas before protection can start.';
const STOPPED='Protection stopped, for example after this computer restarted, and isn\'t watching this Safe. It doesn\'t start again by itself. Start it again here.';
const NOT_RUNNING='The check that watches your wallet isn\'t running.';

const readiness=(key:string,words:string,safe='base-safe',others:{key:string;words:string|null}[]=[],chain='base'):NeedItem=>({
 id:'readiness',kind:'notice',title:words,detail:null,network:chain,since:0,open:key.startsWith('protection')?'protection':null,open_safe:safe,
 technical:[...others.map(o=>({...o,chain,action:null,blocks_trading:false})),{key,chain,words,action:null,blocks_trading:false}],
} as unknown as NeedItem);
/** The page's protection item as pageNeeds builds it: no network in the id, the network in its scope. */
const prot=(chain:string,safe='base-safe')=>({id:`protection:${safe}`,action:{label:'Open protection',to:{kind:'open',to:'protection',scope:{safe,chain}}}});
const ids=(items:{id:string}[])=>items.map(i=>i.id);

describe('Needs you: the readiness line is dropped only when the same wallet’s page item names the same fact',()=>{
 it('backup not saved: only "Save your backup" stays',()=>{
  expect(ids(withoutCoveredReadiness([readiness('backup_unsaved',BACKUP)],[{id:'backup:base-safe'}]))).toEqual([]);
 });
 it('protection needs network fees (protection_off): only the page item stays',()=>{
  expect(readinessKey(readiness('protection_off',FEES))).toBe('protection_off');
  expect(ids(withoutCoveredReadiness([readiness('protection_off',FEES)],[prot('base')]))).toEqual([]);
 });
 it('protection not running, stopped watchdog (protection_needs_restart): only the page item stays',()=>{
  expect(ids(withoutCoveredReadiness([readiness('protection_needs_restart',STOPPED)],[prot('base')]))).toEqual([]);
 });
 it('protection not running, watchdog never started (protection_off): only the page item stays',()=>{
  expect(ids(withoutCoveredReadiness([readiness('protection_off',NOT_RUNNING)],[prot('base')]))).toEqual([]);
 });
 it('a readiness line with no page item (markets not chosen) still shows',()=>{
  const markets=readiness('markets_not_chosen','Choose the markets your agent may trade.');
  expect(ids(withoutCoveredReadiness([markets],[{id:'backup:base-safe'},prot('base')]))).toEqual(['readiness']);
 });
 it('another wallet’s page item does not hide it',()=>{
  expect(ids(withoutCoveredReadiness([readiness('backup_unsaved',BACKUP,'eth-safe')],[{id:'backup:base-safe'}]))).toEqual(['readiness']);
 });
 it('another fact’s page item for the same wallet does not hide it',()=>{
  expect(ids(withoutCoveredReadiness([readiness('backup_unsaved',BACKUP)],[prot('base')]))).toEqual(['readiness']);
  expect(ids(withoutCoveredReadiness([readiness('protection_off',FEES)],[{id:'backup:base-safe'},{id:'root:base-safe'}]))).toEqual(['readiness']);
 });
 it('the fact is the entry whose words are the title, not the first entry',()=>{
  const line=readiness('setup_unfinished','Finish your setup.','base-safe',[{key:'backup_unsaved',words:BACKUP}]);
  expect(readinessKey(line)).toBe('setup_unfinished');
  expect(ids(withoutCoveredReadiness([line],[{id:'backup:base-safe'}]))).toEqual(['readiness']);
 });
 // Security C1, 19 Dec: one Safe on two networks. The page's protection id has no network, so the network is compared.
 it('protection off on network B with the page item only for network A: the line for B stays',()=>{
  for(const key of ['protection_off','protection_needs_restart'])
   expect(ids(withoutCoveredReadiness([readiness(key,FEES,'base-safe',[],'mainnet')],[prot('base')])),key).toEqual(['readiness']);
 });
 it('protection off on network B with the page item for B: the line is dropped',()=>{
  expect(ids(withoutCoveredReadiness([readiness('protection_off',FEES,'base-safe',[],'mainnet')],[prot('base'),prot('mainnet')]))).toEqual([]);
 });
 it('a protection line with no network, or a page item with none, is kept',()=>{
  const noChain={...readiness('protection_off',FEES),technical:[{key:'protection_off',chain:null,words:FEES,action:null,blocks_trading:false}]} as unknown as NeedItem;
  expect(ids(withoutCoveredReadiness([noChain],[prot('base')]))).toEqual(['readiness']);
  expect(ids(withoutCoveredReadiness([readiness('protection_off',FEES)],[{id:'protection:base-safe'}]))).toEqual(['readiness']);
 });
 it('a backup (one per agent wallet) is covered by its item on any network',()=>{
  expect(ids(withoutCoveredReadiness([readiness('backup_unsaved',BACKUP,'base-safe',[],'mainnet')],[{id:'backup:base-safe'}]))).toEqual([]);
 });
 it('a line whose fact can’t be read, and every other server item, show as before',()=>{
  const odd={...readiness('backup_unsaved',BACKUP),technical:null} as unknown as NeedItem;
  const other={...readiness('backup_unsaved',BACKUP),id:'renewal:0'} as NeedItem;
  expect(ids(withoutCoveredReadiness([odd,other],[{id:'backup:base-safe'}]))).toEqual(['readiness','renewal:0']);
 });
});

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});
const BASE:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:'0x1'} as SafeScope;
const fees={safe:'base-safe',protection:{ready:false,status:'needs_funding',reason:'x',chain:'base'}} as unknown as OnboardingStatus;
const needAttrs=()=>view!.root.findAll(n=>typeof n.type==='string'&&n.props['data-need']!=null).map(n=>n.props['data-need'] as string);

describe('Overview lists protection that needs fees once',()=>{
 it('with the page item and the readiness line for the same wallet, one entry and its Open protection',async()=>{
  vi.mocked(consoleCall).mockResolvedValue({blocking:[]});
  vi.mocked(getOnchain).mockResolvedValue({networks:[]});
  expect(protectionNeeds([BASE],[fees]).map(i=>i.id)).toEqual(['protection:base-safe']);
  const summary={needs_you:[readiness('protection_off',FEES)],activity:[]};
  const reads={summary:{value:summary as never,failed:false,retry:vi.fn()},statuses:{value:[fees],failed:false,retry:vi.fn()}};
  await act(async()=>{view=create(<HomePage scopes={[BASE]} onNeed={vi.fn()} onOpen={vi.fn()} noSafes={false} reads={reads as never}/>);});
  expect(needAttrs()).toEqual(['protection:base-safe']);
  const json=JSON.stringify(view!.toJSON());
  expect(json).toContain('Protection on Base needs network fees');
  expect(json).not.toContain(FEES);
 });
 it('a readiness line for a fact the page doesn’t list still shows beside it',async()=>{
  vi.mocked(consoleCall).mockResolvedValue({blocking:[]});
  vi.mocked(getOnchain).mockResolvedValue({networks:[]});
  const summary={needs_you:[readiness('markets_not_chosen','Choose the markets your agent may trade.')],activity:[]};
  const reads={summary:{value:summary as never,failed:false,retry:vi.fn()},statuses:{value:[fees],failed:false,retry:vi.fn()}};
  await act(async()=>{view=create(<HomePage scopes={[BASE]} onNeed={vi.fn()} onOpen={vi.fn()} noSafes={false} reads={reads as never}/>);});
  expect(needAttrs().sort()).toEqual(['protection:base-safe','readiness']);
 });
});
