import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {App} from '../App';
import {consoleCall,type NetworkCapability} from '../api';
import {serializeOwnerNavigation} from '../console/ownerNavigation';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.resetAllMocks();});
// Every sidebar page (including Rules and Billing) opens in the new frame, on an install with three Safes.
it.each(['rules','billing'] as const)('opens %s in the new frame, never the setup frame',async page=>{
 const loc={pathname:'/owner',search:serializeOwnerNavigation({page}),hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',Object.assign(new EventTarget(),{setInterval,clearInterval,setTimeout,clearTimeout,location:loc}));
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({error:'not now'}),{status:503})));
 const safes=[['base-safe','base'],['mainnet-safe','mainnet'],['hyperevm-safe','hyperevm']].map(([name,chain],i)=>({name,chain,safe:'0x'+String(i+1).repeat(40),module:'0x'+'9'.repeat(40),default_context:i===0}));
 vi.mocked(consoleCall).mockImplementation(async name=>name==='list_safes'?safes:{});
 const networks=[{chain:'base',chain_id:8453},{chain:'mainnet',chain_id:1},{chain:'hyperevm',chain_id:999}] as NetworkCapability[];
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).not.toContain('Checking saved setup progress');
 expect(text).not.toContain('quiet-setup');
 expect(text).toContain('Rules');expect(text).toContain('Billing');expect(text).toContain('Settings');
});
