import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {Console,completedSetup} from './Console';
import {consoleCall,type OnboardingStatus} from '../api';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
vi.mock('./PackagesPanel',()=>({PackagesPanel:()=>null}));
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const status=(protection?:OnboardingStatus['protection'])=>({safe:scope.safe,batch_prerequisites:{machine:scope.safe,chain:scope.chain,safe_address:scope.address,execution_confirmed:true,local_root_active:true},recovery_backup:{required:true,saved_by_user:true},protection}) as OnboardingStatus;
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());vi.resetAllMocks();});
it.each([undefined,{ready:false,chain:'base',status:'funding',reason:'Guardian needs gas'},{ready:true,chain:'mainnet',status:'ready',reason:'Different chain'}])('keeps the actual scoped Resume setup entry until protection is ready: %j',async protection=>{
 vi.mocked(consoleCall).mockResolvedValue(status(protection));const resume=vi.fn();
 await act(async()=>{view=create(<Console route={{page:'settings',scope}} navigate={vi.fn()} safes={[{name:scope.safe,chain:scope.chain,safe:scope.address,module:'0x'+'2'.repeat(40),default_context:true}]} scopes={[scope]} onAddChain={vi.fn()} onSetup={resume} onApprovals={vi.fn()} pendingApprovals={null}/>);});
 const button=view!.root.findAllByType('button').find(n=>n.children.join('')==='Resume setup');expect(button).toBeDefined();
 await act(async()=>button!.props.onClick());expect(resume).toHaveBeenCalledWith(scope);
});
 it('only completes the selected Safe with activated root, saved recovery and ready protection',()=>{
 const ready=status({ready:true,chain:'base',status:'ready',reason:'Verified'});
 expect(completedSetup(ready,scope)).toBe(true);
 expect(completedSetup({...ready,safe:'other'},scope)).toBe(false);
 expect(completedSetup({...ready,batch_prerequisites:{...ready.batch_prerequisites!,local_root_active:false}},scope)).toBe(false);
 expect(completedSetup({...ready,recovery_backup:{required:true,saved_by_user:false}},scope)).toBe(false);
 expect(completedSetup(null,scope)).toBe(false);
 // Orbit couldn't check protection just now (a refused read): a finished setup stays finished.
 expect(completedSetup(status({ready:false,chain:'base',status:'unknown',reason:'Your protection wallet’s balance couldn’t be read. Check again in a moment.'}),scope)).toBe(true);
 expect(completedSetup(status({ready:false,chain:'mainnet',status:'unknown',reason:'x'}),scope)).toBe(false);
});
it('completes a configuration-only Safe that has no root to activate',()=>{
 const ready=status({ready:true,chain:'base',status:'ready',reason:'Verified'});
 const configOnly={...ready,batch_prerequisites:{...ready.batch_prerequisites!,local_root_active:false,configuration_only:true,execution_confirmed:true}};
 expect(completedSetup(configOnly,scope)).toBe(true);
 expect(completedSetup({...configOnly,batch_prerequisites:{...configOnly.batch_prerequisites!,execution_confirmed:false}},scope)).toBe(false);
});
