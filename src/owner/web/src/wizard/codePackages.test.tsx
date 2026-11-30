import {afterEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall} from '../api';
import {PackageSelection,onboardingOffer} from './PackageSelection';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const REQUIRED=['dialectic/starter-kit'];
const CATALOG=[
 {package_id:'dialectic/starter-kit',name:'Starter Kit',chains:[8453],access_min_tier:'free'},
 {package_id:'dialectic/gas-top-up',name:'Gas Top Up',chains:[8453],access_min_tier:'free'},
 {package_id:'dialectic/orbit-basic',name:'Orbit Basic',chains:[8453],access_min_tier:'basic'},
 {package_id:'dialectic/borrow',name:'Borrow',chains:[8453],access_min_tier:'pro'},
 {package_id:'dialectic/undeclared',name:'Undeclared',chains:[8453],access_min_tier:null},
];
const avail=CATALOG.map(p=>({id:p.package_id,name:p.name,minTier:p.access_min_tier}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});
async function mount(props:Partial<Parameters<typeof PackageSelection>[0]>){
 vi.mocked(consoleCall).mockImplementation(async()=>({packages:CATALOG,unpinned_curators:[]}));
 const onSelected=vi.fn();
 await act(async()=>{view=create(<PackageSelection chain="base" required={REQUIRED} selected={[]} onSelected={onSelected} onAvailability={vi.fn()} {...props}/>);});
 return {html:JSON.stringify(view!.toJSON()),onSelected};
}

// The page offers Basic directly when the access code includes it.
describe('first setup offers what the access code includes',()=>{
 it('the code’s tier and the tiers below it, read from the signed manifests; never an undeclared one',()=>{
  expect(onboardingOffer(avail)).toEqual(['dialectic/starter-kit','dialectic/gas-top-up']);
  expect(onboardingOffer(avail,'basic')).toEqual(['dialectic/starter-kit','dialectic/gas-top-up','dialectic/orbit-basic']);
  expect(onboardingOffer(avail,'pro')).toEqual(['dialectic/starter-kit','dialectic/gas-top-up','dialectic/orbit-basic','dialectic/borrow']);
  expect(onboardingOffer(avail,'gold')).toEqual(['dialectic/starter-kit','dialectic/gas-top-up']);
 });
 it('Basic shows, and is picked by default, when the code includes it',async()=>{
  const {html,onSelected}=await mount({includedTier:'basic',selectByDefault:true});
  expect(html).toContain('Orbit Basic');expect(html).not.toContain('Borrow');
  expect(onSelected.mock.calls[onSelected.mock.calls.length-1]?.[0]).toContain('dialectic/orbit-basic');
 });
 it('without a code tier, nothing paid shows',async()=>{
  const {html}=await mount({});
  expect(html).not.toContain('Orbit Basic');
 });
});
// "Change packages" keeps a paid package chosen in chat.
describe('a paid package chosen in chat is kept',()=>{
 it('is offered, checked, and says it was chosen in chat; nothing is dropped',async()=>{
  vi.mocked(consoleCall).mockImplementation(async()=>({packages:CATALOG,unpinned_curators:[]}));
  const onSelected=vi.fn();
  await act(async()=>{view=create(<PackageSelection chain="base" required={REQUIRED} selected={['dialectic/borrow']} chosenElsewhere={['dialectic/borrow']} onSelected={onSelected} onAvailability={vi.fn()}/>);});
  const html=JSON.stringify(view!.toJSON());
  expect(html).toContain('Borrow');expect(html).toContain('Chosen with your agent');
  expect(html).not.toContain('no longer available');
  expect(onSelected).not.toHaveBeenCalled();
 });
});
