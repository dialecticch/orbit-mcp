// Settings → Protection shows the protection wallet's fee top-up read-only, in Rules' words, and links to Rules,
// where it is changed and signed. One read (get_gas_top_up, as Rules); nothing is sent.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
vi.mock('../api',async orig=>({...(await orig<typeof import('../api')>()),consoleCall:vi.fn(),getWatchdogSettings:vi.fn(()=>new Promise(()=>{}))}));
import {consoleCall} from '../api';
import {ProtectionTopUpLimit} from './ProtectionTopUpLimit';

const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const guardian='0x'+'3'.repeat(40);
const gas={package_installed:true,guardian_address:guardian,operator_address:'0x'+'2'.repeat(40),active_permission:{status:'permission_available',permissions:[{recipient:guardian,amount_base_units:'250000000000000'}]},draft:{values:{unit:'ETH'}}};
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.mocked(consoleCall).mockReset();});
const text=()=>JSON.stringify(view!.toJSON());

it('shows the protection wallet’s top-up from the one read, and Change in Rules opens Rules',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(gas as never);
 const onRules=vi.fn();
 await act(async()=>{view=create(<ProtectionTopUpLimit scope={scope} onRules={onRules}/>);});
 await act(async()=>{await Promise.resolve();});
 expect(vi.mocked(consoleCall).mock.calls).toEqual([['get_gas_top_up',{chain:'base',safe:'base-safe'}]]);
 expect(text()).toContain('To your protection wallet');
 expect(text()).toContain('Sent each time your protection wallet is topped up.');
 expect(text()).not.toContain('Reading…');
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Change in Rules')!.props.onClick());
 expect(onRules).toHaveBeenCalledOnce();
 expect(vi.mocked(consoleCall)).toHaveBeenCalledTimes(1);
});

it('says Unavailable when the read fails, and still links to Rules',async()=>{
 vi.mocked(consoleCall).mockRejectedValue(new Error('connection reset'));
 await act(async()=>{view=create(<ProtectionTopUpLimit scope={scope} onRules={()=>{}}/>);});
 await act(async()=>{await Promise.resolve();});
 expect(text()).toContain('Unavailable');
 expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).toEqual(['Change in Rules']);
});

it('shows in Settings → Protection both for the selected wallet and in the All chains view',async()=>{
 vi.stubGlobal('location',{pathname:'/owner',search:'',hash:'',origin:'http://localhost'});vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.mocked(consoleCall).mockImplementation(()=>new Promise(()=>{}));
 const {Console}=await import('./Console');
 const safe={name:scope.safe,chain:scope.chain,safe:scope.address,module:'0x'+'3'.repeat(40),default_context:true};
 const slot=()=> <p>Bound watchdog</p>;
 const base={navigate:vi.fn(),safes:[safe],scopes:[scope],onAddChain:vi.fn(),onSetup:vi.fn(),onApprovals:vi.fn(),pendingApprovals:<p/>,adapters:{watchdog:slot}};
 for(const route of [{page:'settings',group:'protection',item:'watchdog',scope},{page:'settings',group:'protection',item:'watchdog'}]){
  await act(async()=>{view=create(<Console {...(base as unknown as Parameters<typeof Console>[0])} route={route as never}/>);});
  const t=text();
  expect(t).toContain('Bound watchdog');
  expect(t).toContain('Change in Rules');
  await act(async()=>view!.unmount());view=undefined;
 }
 vi.unstubAllGlobals();
});
