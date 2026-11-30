import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {WatchdogPanel} from './WatchdogPanel';
import {consoleCall,getWatchdogSettings} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn(),getWatchdogSettings:vi.fn(),applyWatchdogSettings:vi.fn()}));
// Turn on in Settings › Protection asks prepare_watchdog, which answers needs_gas. The panel shows Orbit's words and the top-up.
let view:ReactTestRenderer;
afterEach(()=>{act(()=>view?.unmount());vi.clearAllMocks();vi.unstubAllGlobals();});
const identity={safe:'base-safe',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:8453};
it('shows Orbit’s needs-gas words and the top-up after Turn on',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.mocked(getWatchdogSettings).mockResolvedValue({identity,scope:{safe:identity.expected_safe,chain_id:8453,module:'0x02',guardian:'0x03'},process:'stopped',covered_safes:[],settings:null} as never);
 vi.mocked(consoleCall).mockResolvedValue({status:'needs_gas',owner_words:'Your protection wallet on Base needs network fees to keep protecting your wallet: 0.000751 ETH. Approve the top-up to turn protection back on.',protection_plan:{revision:'r7',available:true,route:'safe_permission',lastEnable:'none',plain:{amount:'0.000751 ETH',estimatedFee:'0.00001 ETH'}}});
 await act(async()=>{view=create(<WatchdogPanel identity={identity}/>);});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 const turnOn=view.root.findAllByType('button').find(b=>[b.props.children].flat().join('')==='Turn on protection')!;
 await act(async()=>{await turnOn.props.onClick();});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 const t=JSON.stringify(view.toJSON());
 expect(t).toContain('Approve the top-up to turn protection back on.');
 expect(t).toContain('0.00001 ETH');
 expect(view.root.findAllByType('button').some(b=>[b.props.children].flat().join('')==='Approve and turn on protection')).toBe(true);
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['prepare_watchdog']);
});
