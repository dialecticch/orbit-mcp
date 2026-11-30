import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {PackageCard,type PackageRow} from './PackagesPanel';
import {consoleCall} from '../api';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const row:PackageRow={package_id:'dialectic/starter-kit',version:'0.9.4',name:'Starter Kit',chains:[1,8453],curator:{id:'dialectic',pubkey:'fixture'},content_only:true,requires_paid_entitlement:false,installed_on:['base-safe'],update_available:false};
let rendered:ReactTestRenderer|undefined;
beforeEach(()=>vi.clearAllMocks());
afterEach(async()=>{await act(async()=>rendered?.unmount());});
async function click(){const b=rendered!.root.findAllByType('button').find(b=>b.children.join('')==='Add to pending changes')!;expect(b.props.disabled).not.toBe(true);await act(async()=>{await b.props.onClick();});}
it('revalidates an installed package through install audit before staging its own ID',async()=>{
 const stage=vi.fn().mockResolvedValue(undefined),changed=vi.fn();vi.mocked(consoleCall).mockResolvedValue({package_id:row.package_id,version:row.version});
 await act(async()=>{rendered=create(<PackageCard p={row} safe="base-safe" chainId={8453} onStagePackage={stage} onChanged={changed}/>);});
 const html=JSON.stringify(rendered!.toJSON());expect(html).toContain('Installed');expect(html).toContain('Ethereum · Base');expect(html).not.toContain('content-only');
 await click();expect(consoleCall).toHaveBeenCalledExactlyOnceWith('install_package',{safe:'base-safe',package_id:row.package_id});expect(stage).toHaveBeenCalledExactlyOnceWith(row.package_id);expect(changed).toHaveBeenCalledTimes(1);
});
it('audit refusal never stages, signs, composes or overrides findings',async()=>{
 const stage=vi.fn();vi.mocked(consoleCall).mockRejectedValue(new Error('Package audit refused'));
 await act(async()=>{rendered=create(<PackageCard p={row} safe="base-safe" chainId={8453} onStagePackage={stage} onChanged={vi.fn()}/>);});
 await click();expect(stage).not.toHaveBeenCalled();expect(consoleCall).toHaveBeenCalledExactlyOnceWith('install_package',{safe:'base-safe',package_id:row.package_id});expect(JSON.stringify(rendered!.toJSON())).toContain('Package safety check did not pass.');
});
it('a late install answer after a Safe change cannot stage into the new Safe',async()=>{
 let release!:(v:unknown)=>void;vi.mocked(consoleCall).mockReturnValue(new Promise(resolve=>{release=resolve;}));const stage=vi.fn();
 await act(async()=>{rendered=create(<PackageCard p={row} safe="base-safe" chainId={8453} onStagePackage={stage} onChanged={vi.fn()}/>);});
 let pending!:Promise<void>;await act(async()=>{const button=rendered!.root.findAllByType('button').find(b=>b.children.join('')==='Add to pending changes')!;pending=button.props.onClick();});
 await act(async()=>rendered!.update(<PackageCard p={row} safe="other-safe" chainId={1} onStagePackage={stage} onChanged={vi.fn()}/>));
 await act(async()=>{release({package_id:row.package_id});await pending;});expect(stage).not.toHaveBeenCalled();
});
it('the production Console wires package staging to the exact Safe and module checkout adapter',async()=>{
 const {Console}=await import('./Console');const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)},stage=vi.fn().mockResolvedValue(undefined);
 vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='list_packages')return {catalog:null,packages:[row],rejected:[],unpinned_curators:[],note:'Verified fixture'};if(name==='get_onboarding_status')return null;if(name==='install_package')return {package_id:row.package_id,version:row.version};throw new Error(name);});
 await act(async()=>{rendered=create(<Console route={{page:'settings',group:'packages',item:'catalog',scope}} navigate={vi.fn()} safes={[{name:scope.safe,chain:scope.chain,safe:scope.address,module:'0x'+'2'.repeat(40),default_context:true}]} scopes={[scope]} onAddChain={vi.fn()} onSetup={vi.fn()} onApprovals={vi.fn()} pendingApprovals={null} adapters={{stageChange:stage}}/>);});
 await click();expect(stage).toHaveBeenCalledExactlyOnceWith(scope,{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[row.package_id]});
},20_000); // Renders the whole production Console: allow for full-suite load (it hit 5 s once in a full run).
