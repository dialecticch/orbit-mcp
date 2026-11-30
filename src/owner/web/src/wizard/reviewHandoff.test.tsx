import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {ProductionSetupAdapter} from './ProductionSetupAdapter';
import {type OnboardingStatus} from '../api';
import type {ProductionSetupProps} from './setupIntegration';
import type {GasStatus} from './GasTopUp';
import type {AllowlistStatus} from './Erc20Allowlist';
import type {WizardState} from './types';
const fixture=vi.hoisted(()=>({status:null as OnboardingStatus|null,rail:null as WizardState|null,gas:null as GasStatus|null,erc:null as AllowlistStatus|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},lastSeen:0,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null})}));
vi.mock('./GasTopUp',async original=>({...await original<typeof import('./GasTopUp')>(),GasTopUp:({status,onReviewed}:{status:GasStatus|null,onReviewed:(s:GasStatus)=>void})=><button data-review="gas" onClick={()=>{expect(status).not.toBeNull();onReviewed(status!);}}>Review gas</button>}));
vi.mock('./Erc20Allowlist',async original=>({...await original<typeof import('./Erc20Allowlist')>(),Erc20Allowlist:({status,onReviewed}:{status:AllowlistStatus|null,onReviewed:(s:AllowlistStatus)=>void})=><button data-review="erc" onClick={()=>{expect(status).not.toBeNull();onReviewed(status!);}}>Review transfers</button>}));
vi.mock('./SetupReview',()=>({SetupReview:()=> <div data-stop="batch-review"/>}));
const address='0x'+'8'.repeat(40),other='0x'+'9'.repeat(40);
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});
it.each(['same','different-safe','different-chain','changed-gas','changed-erc','unreviewed'] as const)('preserves explicit reviews during discovered Safe handoff: %s',async variant=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 fixture.gas={chain:'base',safe_address:address,draft:{safe_address:address,revision:'gas-1',skipped:false,chain:'base',values:{unit:'ETH',operator_amount:'0.0005',guardian_amount:'0.00025'},confirmed:{}},confirmed_for_current_recipients:true,operator_address:'0x'+'2'.repeat(40),guardian_address:'0x'+'3'.repeat(40),active:null,package_installed:false};
 fixture.erc={chain:'base',safe_address:address,draft:{safe_address:address,revision:'erc-1',skipped:false,entries:[]},confirmed:true,active:{status:'absent'},diff:{added:[],removed:[]}};
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'base',machine:null,safe_address:address,credential_saved:true,catalog_access_available:true,package_selection_confirmed:true,setup_plan:{package_ids:['dialectic/gas-top-up','dialectic/erc20-transfers']}}} as unknown as OnboardingStatus;
 fixture.rail={operator:'0x'+'2'.repeat(40),safe:address,tier:'pro',first_swap:null,payment_modes:['operator_pays'],complete:false,current_stage_id:'ownership_transferred',stages:[{id:'ownership_transferred',label:'Ownership',authority:'auto',status:{kind:'pending'}}]};
 vi.stubGlobal('fetch',vi.fn(async (url:string)=>new Response(JSON.stringify(url.endsWith('/get_gas_top_up')?fixture.gas:url.endsWith('/get_erc20_allowlist')?fixture.erc:{}))));
 const props={reviewReceipts:{gas:null,allowlist:null},route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{readLastRun:async()=>({chain:'base',exists:false})}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
 await act(async()=>{await new Promise(resolve=>setTimeout(resolve,20));});
 if(variant!=='unreviewed'){
  await act(async()=>view!.root.findByProps({'data-review':'gas'}).props.onClick());
  expect(JSON.stringify(view!.toJSON())).toContain('Review transfers');
  await act(async()=>view!.root.findByProps({'data-review':'erc'}).props.onClick());
  expect(view!.root.findAllByProps({'data-review':'gas'})).toHaveLength(0);
 }
 const target=variant==='different-safe'?other:address;
 const targetChain=variant==='different-chain'?'mainnet':'base';
 fixture.gas={...fixture.gas!,chain:targetChain,safe:'base-safe',safe_address:target,package_installed:true,draft:{...fixture.gas!.draft,safe_address:target,revision:variant==='changed-gas'?'gas-2':'gas-1'}};
 fixture.erc={...fixture.erc!,chain:targetChain,safe:'base-safe',safe_address:target,draft:{...fixture.erc!.draft,safe_address:target,revision:variant==='changed-erc'?'erc-2':'erc-1'}};
 fixture.status={...fixture.status!,batch_prerequisites:{...fixture.status!.batch_prerequisites!,machine:'base-safe',machine_source:'setup_target',chain:targetChain,safe_address:target}};
 fixture.rail={...fixture.rail!,current_stage_id:'batch_proposed',stages:[{id:'batch_proposed',label:'Review',authority:'needs_owner_signature',status:{kind:'pending'}}]};
 await act(async()=>view!.update(<ProductionSetupAdapter {...props} network={{...props.network,chain:targetChain,chain_id:targetChain==='base'?8453:1}}/>));
 await act(async()=>{await new Promise(resolve=>setTimeout(resolve,20));});
 if(variant==='same'){
  expect(view!.root.findByProps({'data-stop':'batch-review'})).toBeDefined();
  // App adds route.scope and remounts the whole adapter after recovering an identity.
  const route={...props.route,scope:{safe:'base-safe',chain:'base',chainId:8453,address},review:{kind:'batch' as const,safeTxHash:'0x'+'a'.repeat(64)}};
  await act(async()=>view!.update(<ProductionSetupAdapter {...props} key="base:base-safe:initial" route={route}/>));
  await act(async()=>{await new Promise(resolve=>setTimeout(resolve,20));});
  expect(view!.root.findByProps({'data-stop':'batch-review'})).toBeDefined();
 }
 // At the batch stage Orbit's own confirmed drafts for this wallet count as reviewed (the user checks them on Approve), so a
 // reopened or re-keyed page never walks back through gas and recipients.
 else expect(view!.root.findByProps({'data-stop':'batch-review'})).toBeDefined();
});
it('at the batch stage a draft Orbit has not confirmed is still asked',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 fixture.gas={chain:'base',safe_address:address,draft:{safe_address:address,revision:'gas-1',skipped:false,chain:'base',values:{unit:'ETH',operator_amount:'0.0005',guardian_amount:'0.00025'},confirmed:null},confirmed_for_current_recipients:false,operator_address:'0x'+'2'.repeat(40),guardian_address:'0x'+'3'.repeat(40),active:null,package_installed:true};
 fixture.erc={chain:'base',safe_address:address,draft:{safe_address:address,revision:'erc-1',skipped:false,entries:[]},confirmed:true,active:{status:'absent'},diff:{added:[],removed:[]}};
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'base',machine:'base-safe',machine_source:'setup_target',safe_address:address,credential_saved:true,catalog_access_available:true,package_selection_confirmed:true,setup_plan:{package_ids:['dialectic/gas-top-up','dialectic/erc20-transfers']}}} as unknown as OnboardingStatus;
 fixture.rail={operator:'0x'+'2'.repeat(40),safe:address,tier:'pro',first_swap:null,payment_modes:['operator_pays'],complete:false,current_stage_id:'batch_proposed',stages:[{id:'batch_proposed',label:'Review',authority:'needs_owner_signature',status:{kind:'pending'}}]};
 vi.stubGlobal('fetch',vi.fn(async (url:string)=>new Response(JSON.stringify(url.endsWith('/get_gas_top_up')?fixture.gas:url.endsWith('/get_erc20_allowlist')?fixture.erc:{}))));
 const props={reviewReceipts:{gas:null,allowlist:null},route:{page:'setup'},context:null,network:{chain:'base',chain_id:8453,quick_setup:true},token:'test',presets:{unavailable:'fixture'},navigate:vi.fn(),onAddChain:vi.fn(),transport:{readLastRun:async()=>({chain:'base',exists:false})}} as unknown as ProductionSetupProps;
 await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
 await act(async()=>{await new Promise(resolve=>setTimeout(resolve,20));});
 expect(view!.root.findAllByProps({'data-stop':'batch-review'})).toHaveLength(0);
});
