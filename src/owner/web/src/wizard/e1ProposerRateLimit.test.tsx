import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {SetupProposer} from './SetupProposer';
import {asServiceFault,serviceFault} from './types';
import {getSafeServiceSettings} from '../api';
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),getSafeServiceSettings:vi.fn(),saveSafeServiceSettings:vi.fn()}));
vi.mocked(getSafeServiceSettings).mockResolvedValue({configured:false,source:'none',editable:true,revision:'rev-1',origin:'https://api.safe.global',verification:'not_checked'});
import type {LiveSetupContext,ScopedSetupTransport,SetupContext} from './setupIntegration';
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));

/** Which error shape reaches the proposer step on each path. The calm card ("Use owner export" as the one primary) is gated on
 *  `serviceFault(stage.status)`, typed only on a could_not_observe status; a rate limit hit while setting the proposer
 *  arrives as the run report's typed `stopped_code` (`live.runFault`) and shows the same card, never the raw run sentence. */
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const context:SetupContext={chain:'base',chainId:8453,destination:{chain:'base',chainId:8453,safe:'base-safe',address:'0x'+'2'.repeat(40)}};
const transport=()=>({selectTransport:vi.fn().mockResolvedValue(undefined)} as unknown as ScopedSetupTransport);
const RATE_LIMIT='Safe transaction service HTTP 429: rate limit exceeded, retry after 60s (a long provider message that fills the screen as one raw block)';
const primaries=(v:ReactTestRenderer)=>v.root.findAll(n=>n.type==='button'&&n.props.className==='wz-primary').map(b=>b.children.join(''));
const ghosts=(v:ReactTestRenderer)=>v.root.findAll(n=>n.type==='button'&&n.props.className==='wz-ghost').map(b=>b.children.join(''));
const hasText=(v:ReactTestRenderer,s:string)=>JSON.stringify(v.toJSON()).includes(s);

describe('E1: proposer rate-limit error shape by path',()=>{
 it('types serviceFault only on a could_not_observe status, never on a pending one',()=>{
  expect(serviceFault({kind:'could_not_observe',why:'x',actor:'curator',code:'rate_limited'} as never)).toBe('rate_limited');
  expect(serviceFault({kind:'pending',authority:'auto'} as never)).toBeNull();     // a run-time 429 leaves the stage pending
  expect(serviceFault({kind:'could_not_observe',why:'x',actor:'curator'} as never)).toBeNull(); // no code
  // The run report's typed stop code is the second source of the same fault.
  expect(asServiceFault('rate_limited')).toBe('rate_limited');
  expect(asServiceFault('Safe transaction service HTTP 429')).toBeNull();
  expect(asServiceFault(null)).toBeNull();
 });

 it('CHECK path (stage carries the fault): owner export is the one primary, calm card',async()=>{
  const live={rail:{operator:'0x'+'3'.repeat(40),stages:[{id:'proposer_set',status:{kind:'could_not_observe',why:'Safe service 429',actor:'curator',code:'rate_limited'}}]},readiness:{handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:2}},running:false,awaitingConfirmation:false,recheck:vi.fn(),checkRequestStatus:vi.fn()} as unknown as LiveSetupContext;
  await act(async()=>{view=create(<SetupProposer context={context} live={live} transport={transport()}/>);});
  expect(primaries(view!)).toContain('Use owner export');            // calm card, primary action
  expect(ghosts(view!)).not.toContain('Use owner export instead');   // not demoted to a link
  expect(ghosts(view!)).toContain('Try the service again');
 });

 it('SET path (429 while registering, stage still pending): the typed stop code puts up the same calm card — E1 fixed',async()=>{
  const live={rail:{operator:'0x'+'3'.repeat(40),current_stage_id:'proposer_set',stages:[{id:'proposer_set',authority:'auto',status:{kind:'pending'}}]},readiness:{handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:2}},running:false,awaitingConfirmation:false,runError:null,runNote:RATE_LIMIT,runFault:'rate_limited',recheck:vi.fn(),checkRequestStatus:vi.fn()} as unknown as LiveSetupContext;
  await act(async()=>{view=create(<SetupProposer context={context} live={live} transport={transport()}/>);});
  // The raw 429 is not rendered anywhere on the card.
  const open=(node:{type:unknown;children:unknown[]}):string=>node.type==='details'?'':node.children.map(c=>typeof c==='string'?c:open(c as {type:unknown;children:unknown[]})).join(' ');
  expect(open(view!.root as unknown as {type:unknown;children:unknown[]})).not.toContain('HTTP 429');
  expect(hasText(view!,'HTTP 429')).toBe(false);
  expect(hasText(view!,'Safe’s service is busy right now.')).toBe(true);
  // Owner export IS the one primary; the demoted ghost link is gone; the recovery button is the service retry.
  expect(primaries(view!)).toEqual(['Use owner export']);
  expect(ghosts(view!)).not.toContain('Use owner export instead');
  expect(ghosts(view!)).not.toContain('Check proposer status');
  expect(ghosts(view!)).toContain('Try the service again');
  expect(ghosts(view!)).toContain('Add a Safe API key');
 });
});
