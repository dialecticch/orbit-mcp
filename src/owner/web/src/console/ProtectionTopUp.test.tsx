import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {ProtectionTopUp} from './ProtectionTopUp';
import {consoleCall} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
// prepare_watchdog answers needs_gas with Orbit's words and the protection plan. Settings › Protection
// shows those words, the plan's amount and fee, and one "Approve and turn on protection"; the click sends that exact
// revision, then starts the watchdog again. Nothing is sent before the click.
let view:ReactTestRenderer;
afterEach(()=>{act(()=>view?.unmount());vi.clearAllMocks();});
const identity={safe:'base-safe',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:8453};
const plan={scope:{chain:'base',safe:identity.safe,chainId:identity.expected_chain_id,address:identity.expected_safe},revision:'r7',available:true,route:'safe_permission',lastEnable:'none',plain:{amount:'0.000751 ETH',estimatedFee:'0.00001 ETH'}};
const words='Your protection wallet on Base needs network fees to keep protecting your wallet: 0.000751 ETH. Approve the top-up to turn protection back on.';
const text=()=>JSON.stringify(view.toJSON());
const button=(l:string)=>view.root.findAllByType('button').find(b=>[b.props.children].flat().join('')===l);
it('shows Orbit’s words, the amount and the fee, and sends only on Approve',async()=>{
 vi.mocked(consoleCall).mockResolvedValue({});
 const onDone=vi.fn();
 await act(async()=>{view=create(<ProtectionTopUp identity={identity} words={words} plan={plan as never} onDone={onDone}/>);});
 expect(text()).toContain(words);expect(text()).toContain('0.000751 ETH');expect(text()).toContain('0.00001 ETH');
 expect(consoleCall).not.toHaveBeenCalled();
 await act(async()=>{await button('Approve and turn on protection')!.props.onClick();});
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['enable_guardian_protection','prepare_watchdog']);
 expect(vi.mocked(consoleCall).mock.calls[0][1]).toEqual({...identity,revision:'r7'});
 expect(onDone).toHaveBeenCalled();
});
it('never offers Approve over a request still in flight, or a plan Orbit says it cannot pay here',async()=>{
 await act(async()=>{view=create(<ProtectionTopUp identity={identity} words={words} plan={{...plan,lastEnable:'pending'} as never} onDone={()=>{}}/>);});
 expect(button('Approve and turn on protection')).toBeUndefined();
 expect(text()).toContain('still being confirmed');
 await act(async()=>{view.update(<ProtectionTopUp identity={identity} words={words} plan={{...plan,available:false} as never} onDone={()=>{}}/>);});
 expect(button('Approve and turn on protection')?.props.disabled??true).toBe(true);
});
it('a refused top-up says nothing was sent, in Orbit’s words when given',async()=>{
 vi.mocked(consoleCall).mockRejectedValueOnce(Object.assign(new Error('x'),{status:422,data:{code:'protection_plan_changed',owner_words:'The amount changed. Check it again.'}}));
 await act(async()=>{view=create(<ProtectionTopUp identity={identity} words={words} plan={plan as never} onDone={()=>{}}/>);});
 await act(async()=>{await button('Approve and turn on protection')!.props.onClick();});
 expect(text()).toContain('The amount changed. Check it again.');
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['enable_guardian_protection']);
});
it('Settings reads the plan for a wallet whose protection is off and offers its top-up there',async()=>{
 const {ProtectionOffCard}=await import('./ProtectionTopUp');
 vi.mocked(consoleCall).mockResolvedValue(plan);
 await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>);});
 expect(text()).toContain('Protection isn’t on yet on Base. Your protection wallet needs network fees: 0.000751 ETH. Approve the top-up to turn it on.');
 expect(text()).not.toContain('keep protecting');
 const {protectionOffWords}=await import('./ProtectionTopUp');
 expect(protectionOffWords('Base',null)).toBe('Protection is off on Base.');
 expect(protectionOffWords('Base',{...plan,lastEnable:'confirmed'} as never)).toContain('turn protection back on');
 expect(button('Approve and turn on protection')).toBeDefined();
 vi.mocked(consoleCall).mockResolvedValue({...plan,already_approved_by:'spending_plan'});
 const onSetup=vi.fn();
 await act(async()=>{view.update(<ProtectionOffCard key="b" identity={{...identity,safe:'other'}} network="Base" onSetup={onSetup} onChanged={()=>{}}/>);});
 await act(async()=>{button('Turn on protection')!.props.onClick();});
 expect(onSetup).toHaveBeenCalled();
});
// Check again asks Orbit for the plan again (it rebuilds when the guardian's balance changes).
it('Check again reads the plan afresh',async()=>{
 const {ProtectionOffCard}=await import('./ProtectionTopUp');
 vi.mocked(consoleCall).mockResolvedValueOnce(plan).mockResolvedValueOnce({...plan,revision:'r8',plain:{amount:'0.0002 ETH',estimatedFee:'0.00001 ETH'}});
 await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>);});
 await act(async()=>{button('Check again')!.props.onClick();});
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['get_protection_plan','get_protection_plan']);
 expect(text()).toContain('0.0002 ETH');
});

it('says that Orbit takes longer, not that something failed, when the plan read got no answer; a refusal says neither',async()=>{
 const {ProtectionOffCard,PLAN_SLOW}=await import('./ProtectionTopUp');
 const card=(safe:string)=><ProtectionOffCard key={safe} identity={{...identity,safe}} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>;
 vi.mocked(consoleCall).mockRejectedValue(Object.assign(new Error('x'),{noAnswer:true}));
 await act(async()=>{view=create(card('a'));});
 expect(text()).toContain('Protection is off on Base.');expect(text()).toContain(PLAN_SLOW);expect(text()).not.toContain('needs network fees');expect(button('Turn on protection')).toBeDefined();
 vi.mocked(consoleCall).mockRejectedValue(new Error('no'));
 await act(async()=>{view.update(card('b'));});
 expect(text()).toContain('Protection is off on Base.');expect(text()).not.toContain(PLAN_SLOW);
});
