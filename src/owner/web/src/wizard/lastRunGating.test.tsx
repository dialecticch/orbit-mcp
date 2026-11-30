import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {ProductionSetupAdapter} from './ProductionSetupAdapter';
import {consoleCall,type OnboardingStatus} from '../api';
import type {ProductionSetupProps,SetupContext} from './setupIntegration';
import type {WizardState} from './types';
import type {AddChainContext} from '../console/ownerShellAdapters';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));

// The page does not ask for the last run until the scope names a Safe, proved at the real adapter boundary (the integration it
// hands to the Wizard). Covers add-network and opening Setup for a network that already has a configured Safe (`configuredOnNetwork`).

vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
const fixture=vi.hoisted(()=>({status:null as OnboardingStatus|null,rail:null as WizardState|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'mainnet',rail:fixture.rail},lastSeen:0,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./SetupCredential',()=>({SetupCredential:()=> <p data-test-credential>Credential payment step</p>}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null})}));

const source={safe:'hyper-safe',chain:'hyperevm',chainId:999,address:'0x'+'1'.repeat(40)};
const newSafeAddress='0x'+'6'.repeat(40);
const rail:WizardState={safe:null,operator:null,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'collect_inputs',stages:[{id:'collect_inputs',label:'Gather inputs',status:{kind:'pending'},authority:'auto'}]} as unknown as WizardState;
const sourceField={machine:source.safe,chain:source.chain,chain_id:source.chainId,safe:source.address,owners:[],threshold:null,owner_provenance:'unavailable',current_verified:false};
const returnTo={page:'manage_networks',source_machine:source.safe,source_chain_id:source.chainId,source_safe:source.address};
// No destination chosen yet: `exactAddChainContext` only checks the
// destination's own Safe once the route names one (`d.scope`), so these
// placeholder machine/safe values are never compared while it is absent.
const contextNoDestination:AddChainContext={revision:'rev0',source:sourceField,destination:{chain:'mainnet',chain_id:1,machine:'pending',safe:'0x'+'0'.repeat(40),resume_status:'not_started',current_verified:false},return_to:returnTo} as unknown as AddChainContext;
const destinationScope={safe:'mainnet-safe',chain:'mainnet',chainId:1,address:newSafeAddress};
const contextWithDestination:AddChainContext={revision:'rev1',source:sourceField,destination:{chain:'mainnet',chain_id:1,machine:destinationScope.safe,safe:destinationScope.address,resume_status:'saved_progress',current_verified:false},return_to:returnTo} as unknown as AddChainContext;

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.clearAllMocks();fixture.status=null;fixture.rail=null;});

describe('last-run is not asked for before a destination Safe is named',()=>{
  it('adding a network with no destination chosen yet makes no last-run call',async()=>{
    vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
    vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
    fixture.rail=rail;
    // This resolved value would let the ask-anyway path reach the transport call, so no call here means the gate stopped it.
    vi.mocked(consoleCall).mockResolvedValue(contextNoDestination);
    const readLastRun=vi.fn(async()=>({chain:'mainnet',exists:false}));
    const props={
      route:{page:'setup',journey:{kind:'add-chain',source,returnTo:'manage_networks'}},
      context:contextNoDestination,
      network:{chain:'mainnet',chain_id:1,quick_setup:true},
      token:'test',
      presets:{unavailable:'fixture'},
      navigate:vi.fn(),
      onAddChain:vi.fn(),
      transport:{run:vi.fn(),readLastRun},
    } as unknown as ProductionSetupProps;

    await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
    for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
    const html=JSON.stringify(view!.toJSON());
    expect(html).not.toContain('Source context unavailable');
    // No destination yet: no call, genuine or not.
    expect(readLastRun).not.toHaveBeenCalled();
  });

  it('adding a network once the destination Safe is named asks for the last run',async()=>{
    vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
    vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
    fixture.rail=rail;
    vi.mocked(consoleCall).mockResolvedValue(contextWithDestination);
    const readLastRun=vi.fn(async()=>({chain:'mainnet',exists:false}));
    const props={
      // The route itself already names the destination (`scope`), so no status-read choreography is needed.
      route:{page:'setup',scope:destinationScope,journey:{kind:'add-chain',source,destination:{chain:'mainnet',chainId:1,scope:destinationScope},returnTo:'manage_networks'}},
      context:contextWithDestination,
      network:{chain:'mainnet',chain_id:1,quick_setup:true},
      token:'test',
      presets:{unavailable:'fixture'},
      navigate:vi.fn(),
      onAddChain:vi.fn(),
      transport:{run:vi.fn(),readLastRun},
    } as unknown as ProductionSetupProps;

    await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
    for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
    const html=JSON.stringify(view!.toJSON());
    expect(html).not.toContain('Source context unavailable');
    expect(readLastRun).toHaveBeenCalled();
  });

  it('a plain (non add-chain) setup still asks immediately: the gate is add-chain only',async()=>{
    vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
    vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
    fixture.rail=rail;fixture.status=null;
    const readLastRun=vi.fn(async()=>({chain:'base',exists:false}));
    const props={
      route:{page:'setup'},
      context:null,
      network:{chain:'base',chain_id:8453,quick_setup:true},
      token:'test',
      presets:{unavailable:'fixture'},
      navigate:vi.fn(),
      onAddChain:vi.fn(),
      transport:{run:vi.fn(),readLastRun},
    } as unknown as ProductionSetupProps;
    await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
    await act(async()=>{await new Promise(r=>setTimeout(r,0));});
    expect(readLastRun).toHaveBeenCalled();
  });

  it('a configured network with no destination chosen yet makes no last-run call',async()=>{
    vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
    vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
    fixture.rail=rail;fixture.status=null;
    const readLastRun=vi.fn(async()=>({chain:'base',exists:false}));
    const props={
      route:{page:'setup'},
      context:null,
      network:{chain:'base',chain_id:8453,quick_setup:true},
      token:'test',
      presets:{unavailable:'fixture'},
      navigate:vi.fn(),
      onAddChain:vi.fn(),
      transport:{run:vi.fn(),readLastRun},
      configuredOnNetwork:true,
    } as unknown as ProductionSetupProps;
    await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
    for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
    expect(readLastRun).not.toHaveBeenCalled();
  });

  it('a configured network asks for the last run once the destination Safe is picked',async()=>{
    vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
    vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}')));
    fixture.rail=rail;fixture.status=null;
    const readLastRun=vi.fn(async(_context:SetupContext)=>({chain:'base',exists:false}));
    const baseDestination={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'7'.repeat(40)};
    const props={
      route:{page:'setup',scope:baseDestination},
      context:null,
      network:{chain:'base',chain_id:8453,quick_setup:true},
      token:'test',
      presets:{unavailable:'fixture'},
      navigate:vi.fn(),
      onAddChain:vi.fn(),
      transport:{run:vi.fn(),readLastRun},
      configuredOnNetwork:true,
    } as unknown as ProductionSetupProps;
    await act(async()=>{view=create(<ProductionSetupAdapter {...props}/>);});
    for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
    expect(readLastRun).toHaveBeenCalled();
    // Named a Safe, not a chain-only guess: the scope the transport receives
    // carries that destination's own name (`destination_safe` on the wire).
    expect(readLastRun.mock.calls[0][0].destination?.safe).toBe('base-safe');
  });
});
