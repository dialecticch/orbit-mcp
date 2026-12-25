import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {ProtectionOffCard,ProtectionTopUp} from './ProtectionTopUp';
import {consoleCall} from '../api';
import {NOT_ON_YET_TITLE,NOT_SENT_HINT,NOT_SENT_LINE,PENDING_TRANSFER_LINE,RESEND_HINT,SEE_TRANSFER,UNCONFIRMED_HINT,UNCONFIRMED_LINE} from '../wizard/openTransfer';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
// Settings › Protection while the payment for the protection wallet's fees is open: the same words as setup, and Check again
// asks Orbit once per press to send exactly that payment again. No read, timer or new mount sends anything.
let view:ReactTestRenderer;
beforeEach(()=>vi.useFakeTimers());
afterEach(()=>{act(()=>view?.unmount());vi.useRealTimers();vi.mocked(consoleCall).mockReset();});
const identity={safe:'base-safe',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:8453};
const ready={scope:{chain:'base',safe:'base-safe',chainId:8453,address:'0x'+'1'.repeat(40)},revision:'r1',available:true,route:'operator_native',lastEnable:'none',plain:{amount:'0.000751 ETH',estimatedFee:'0.00001 ETH'}};
const open=(transfer_state?:unknown,more:object={})=>({...ready,available:false,lastEnable:'pending',transactionHash:'0x'+'a'.repeat(64),...(transfer_state===undefined?{}:{transfer_state}),...more});
const text=()=>JSON.stringify(view.toJSON());
const buttons=(label:string)=>view.root.findAllByType('button').filter(b=>[b.props.children].flat().join('')===label);
const settle=async()=>{for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});};
let now:unknown,answer:()=>Promise<unknown>;
const calls=(name:string)=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]===name);
const mount=async(plan:unknown)=>{now=plan;answer=async()=>({});vi.mocked(consoleCall).mockImplementation((async(name:string)=>name==='get_protection_plan'?now:name==='enable_guardian_protection'?answer():{}) as never);
 await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>);});await settle();};
const press=async(label='Check again')=>{await act(async()=>{buttons(label)[0].props.onClick();});await settle();};

describe('what Settings says about an open payment',()=>{
 it('the network doesn’t know it',async()=>{await mount(open('not_on_network'));
  for(const said of [NOT_ON_YET_TITLE,NOT_SENT_LINE,NOT_SENT_HINT])expect(text()).toContain(said);
  for(const never of ['on their way','higher network fee','Approve and send',SEE_TRANSFER])expect(text()).not.toContain(never);});
 it('the network has it',async()=>{await mount(open('on_network'));
  for(const said of [PENDING_TRANSFER_LINE,RESEND_HINT,SEE_TRANSFER])expect(text()).toContain(said);
  expect(text()).not.toContain(NOT_ON_YET_TITLE);});
 it.each([['unconfirmed'],[undefined],['something new']])('not certain (%s)',async state=>{await mount(open(state));
  for(const said of [NOT_ON_YET_TITLE,UNCONFIRMED_LINE,UNCONFIRMED_HINT])expect(text()).toContain(said);
  for(const never of ['on their way','higher network fee',NOT_SENT_LINE])expect(text()).not.toContain(never);});
});

it.each([['not_on_network'],['on_network'],['unconfirmed'],[undefined]])('one press reads, then asks Orbit once for that payment (%s)',async state=>{
 await mount(open(state));expect(buttons('Check again')).toHaveLength(1);vi.mocked(consoleCall).mockClear();
 await press();
 expect(vi.mocked(consoleCall).mock.calls.slice(0,2).map(c=>c[0])).toEqual(['get_protection_plan','enable_guardian_protection']);
 expect(calls('enable_guardian_protection')).toHaveLength(1);expect(calls('enable_guardian_protection')[0][1]).toEqual({...identity,revision:'r1'});
});
it('a double press sends one request, and the button says it is busy',async()=>{
 await mount(open('not_on_network'));let done=(_:unknown)=>{};answer=()=>new Promise(r=>{done=r;});
 const pressed=buttons('Check again')[0].props.onClick;await act(async()=>{pressed();pressed();});await settle();
 await act(async()=>{pressed();});await settle();
 expect(calls('enable_guardian_protection')).toHaveLength(1);expect(buttons('Checking…')[0].props.disabled).toBe(true);
 await act(async()=>{done({});});await settle();expect(calls('enable_guardian_protection')).toHaveLength(1);
});
it('sends nothing without a press, however long it stays open',async()=>{
 await mount(open('not_on_network'));
 for(let i=0;i<30;i++){await act(async()=>{vi.advanceTimersByTime(10_000);});await settle();}
 expect(calls('get_protection_plan').length).toBeGreaterThan(5);expect(calls('enable_guardian_protection')).toHaveLength(0);
});
it.each([
 ['refused',{...ready,lastEnable:'refused'}],['settled',{...ready,lastEnable:'confirmed'}],
 ['another plan’s',open('not_on_network',{revision:'r2'})],['of unknown outcome',{...open(),lastEnable:'unknown',transactionHash:undefined}],
])('sends nothing when the read finds the payment %s',async(_what,next)=>{
 await mount(open('not_on_network'));now=next;await press();
 expect(calls('enable_guardian_protection')).toHaveLength(0);
});
it('a failed resend says so and keeps the button',async()=>{
 await mount(open('not_on_network'));answer=async()=>{throw new Error('no');};await press();
 expect(text()).toContain('That step did not complete. Nothing was sent twice.');expect(buttons('Check again')).toHaveLength(1);
});
it('a first approval still needs an available plan',async()=>{
 await act(async()=>{view=create(<ProtectionTopUp identity={identity} words="w" plan={{...ready,available:false} as never} onDone={()=>{}}/>);});
 const b=buttons('Approve and turn on protection')[0];expect(b.props.disabled).toBe(true);await act(async()=>{await b.props.onClick();});
 expect(consoleCall).not.toHaveBeenCalled();
});
