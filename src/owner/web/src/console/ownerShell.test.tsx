import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {beforeEach,describe,expect,it,vi} from 'vitest';
import {Console,planRoute,type OwnerConsoleProps,type ManagedSafe} from './Console';
import {Sidebar} from './OwnerShell';
import {navigationUrl,readNavigation} from './ownerNavigationHost';
import {scopeForSafe,readNavigationCatalog,exactReviewedStatus,addChainContextArgs,exactAddChainContext,routeReadKey} from './ownerShellModel';
import {parseOwnerNavigation,serializeOwnerNavigation,type OwnerRoute,type SafeScope} from './ownerNavigation';
import type {AddChainContext} from './ownerShellAdapters';
import type {PackageRow} from './PackagesPanel';
import type {NetworkCapability,ReviewedBatchStatus} from '../api';
import {initialNetworkChoices} from '../wizard/InitialNetworkChoice';
import {consoleCall} from '../api';
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),consoleCall:vi.fn()}));
beforeEach(()=>{vi.clearAllMocks();vi.stubGlobal('location',{pathname:'/owner',search:'',hash:'',origin:'http://localhost'});vi.stubGlobal('sessionStorage',{getItem:()=>null});});
const source:SafeScope={safe:'base-machine',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const target:SafeScope={safe:'eth-machine',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
const hash='0x'+'a'.repeat(64);
const networks=[{chain:'base',chain_id:8453},{chain:'mainnet',chain_id:1}];
const safe:ManagedSafe={name:source.safe,chain:source.chain,safe:source.address,module:'0x'+'3'.repeat(40),default_context:true};
const pkg:PackageRow={package_id:'dialectic/usd-yield',version:'1.0',name:'Current yield package',curator:{id:'dialectic',pubkey:'key'},tier:'basic',access_min_tier:'pro',chains:[8453],content_only:false,installed_on:[],update_available:false};
const packageRoute:OwnerRoute={page:'settings',group:'packages',item:'subscription',scope:source,packageId:pkg.package_id,returnTo:{page:'settings',group:'packages',item:'catalog',scope:source,packageFilter:'installed',packageQuery:'USDC'}};
const addRoute:OwnerRoute={page:'setup',section:'approval',scope:target,review:{kind:'batch',safeTxHash:hash},journey:{kind:'add-chain',source,destination:{chain:'mainnet',chainId:1,scope:target},returnTo:'manage_networks'},returnTo:{page:'settings',group:'safe',item:'owners-networks',scope:source}};
const props=(route:OwnerRoute):OwnerConsoleProps=>({route,navigate:vi.fn(),safes:[safe],scopes:[source],onAddChain:vi.fn(),onSetup:vi.fn(),onApprovals:vi.fn(),pendingApprovals:<p>Real pending proposal component slot</p>});
describe('owner host navigation binding',()=>{
 it('retains host authentication and fragment without copying them to parsed navigation',()=>{
  const url=navigationUrl({pathname:'/owner',search:'?token=PRIVATE&chain=base&tab=wizard&host=keep',hash:'#host-entry'},packageRoute);
  const u=new URL(url,'http://localhost');expect(u.searchParams.get('token')).toBe('PRIVATE');expect(u.hash).toBe('#host-entry');expect(u.searchParams.get('host')).toBe('keep');expect(u.searchParams.has('chain')).toBe(false);expect(u.searchParams.has('tab')).toBe(false);
  const parsed=parseOwnerNavigation(u.search);expect(parsed).toEqual({kind:'route',route:packageRoute});expect(JSON.stringify(parsed)).not.toContain('PRIVATE');
 });
 it('canonicalizes legacy chain through verified network data before any wizard routing',()=>{expect(readNavigation('?chain=base&token=PRIVATE',networks)).toEqual({kind:'route',route:{page:'setup',journey:{kind:'setup',destination:{chain:'base',chainId:8453}}}});expect(readNavigation('?nav_v=1&nav_page=manage&chain=base',networks).kind).toBe('recovery');});
 it('preserves package and add-chain returns through reload and history URLs',()=>{for(const route of [packageRoute,addRoute]){const url=navigationUrl({pathname:'/owner',search:'?token=PRIVATE',hash:''},route);expect(readNavigation(new URL(url,'http://localhost').search,networks)).toEqual({kind:'route',route});}});
 it('preserves ordinary in-progress package search whitespace',()=>{const route:OwnerRoute={page:'settings',group:'packages',item:'catalog',scope:source,packageQuery:' USDC '};expect(parseOwnerNavigation(serializeOwnerNavigation(route))).toEqual({kind:'route',route});});
 it('keeps presentation changes out of read scope, and includes source/review identity',()=>{expect(routeReadKey({...packageRoute,packageQuery:'ETH'})).toBe(routeReadKey(packageRoute));expect(routeReadKey({...addRoute,review:{kind:'batch',safeTxHash:'0x'+'b'.repeat(64)}})).not.toBe(routeReadKey(addRoute));});
 it('refuses malformed routes before constructing a new host URL',()=>{expect(()=>navigationUrl({pathname:'/owner',search:'?token=PRIVATE',hash:''},{page:'settings',scope:{...source,address:'0x0'}})).toThrow();});
});
describe('production context projections',()=>{
 it('binds scope to exact network identity and rejects zero/ambiguous values',()=>{expect(scopeForSafe(safe,networks)).toEqual(source);expect(scopeForSafe(safe,[...networks,networks[0]])).toBeNull();expect(scopeForSafe({...safe,safe:'0x'+'0'.repeat(40)},networks)).toBeNull();});
 it('opens Manage and Policy for a Safe on a retired chain that no picker offers',()=>{
  const retired:NetworkCapability={chain:'optimism',chain_id:10,environment:'mainnet',quick_setup:false,existing_safe_config:false,new_setup_available:false,setup_retired:true,existing_safe_manage:true,note:'Optimism is not available in this release: no new setup, add-chain or quote. Existing Safes on it remain readable in Manage.'};
  const rows=[...networks,retired];
  const opSafe:ManagedSafe={name:'op-machine',chain:'optimism',safe:'0x'+'4'.repeat(40),module:'0x'+'5'.repeat(40),default_context:false};
  const scope=scopeForSafe(opSafe,rows);
  expect(scope).toEqual({safe:'op-machine',chain:'optimism',chainId:10,address:opSafe.safe});
  const settings=renderToStaticMarkup(<Console {...props({page:'settings',group:'safe',item:'owners-networks',scope:scope!})} safes={[opSafe]} scopes={[scope!]}/>);
  expect(settings).toContain('data-console-panel="settings"');expect(settings).toContain(opSafe.safe);
  const policy=renderToStaticMarkup(<Console {...props({page:'settings',group:'permissions',item:'mandate',scope:scope!})} safes={[opSafe]} scopes={[scope!]}/>);
  expect(policy).toContain('Agent mandate');expect(policy).toContain(opSafe.safe);
  const manage=renderToStaticMarkup(<Console {...props({page:'settings',group:'safe',item:'owners-networks',scope:scope!})} safes={[opSafe]} scopes={[scope!]} setupRetired={!!rows.find(n=>n.chain===scope!.chain&&(n as NetworkCapability).setup_retired)}/>);
  expect(manage).not.toContain('>Setup<');expect(manage).not.toContain('Resume setup');expect(manage).toContain('Setup is not available for this network in this release');
  for(const adding of [true,false])expect(initialNetworkChoices([...rows.slice(0,2).map(n=>({...n,environment:'mainnet',quick_setup:true,existing_safe_config:true,note:''})),retired],adding).map(n=>n.chain)).not.toContain('optimism');
 });
 it('reads catalog only for exact selected chain; navigation never installs or subscribes',async()=>{vi.mocked(consoleCall).mockResolvedValue({packages:[pkg]});expect(await readNavigationCatalog(packageRoute)).toEqual([pkg]);expect(consoleCall).toHaveBeenCalledExactlyOnceWith('list_packages',{chain:8453});});
 it('projects real add-chain Args and retains source after reload',()=>{expect(addChainContextArgs(addRoute)).toEqual({source_safe:source.safe,expected_source_safe:source.address,expected_source_chain_id:8453,chain:'mainnet',expected_chain_id:1,safe:target.safe,expected_safe:target.address,return_to:'manage_networks'});expect(addChainContextArgs({page:'setup'})).toBeNull();});
 it('requires all returned add-chain identities and return binding to match',()=>{
  const context:AddChainContext={revision:hash,source:{machine:source.safe,chain:'base',chain_id:8453,safe:source.address,owners:[],threshold:null,owner_provenance:'unavailable',current_verified:false},destination:{chain:'mainnet',chain_id:1,machine:target.safe,safe:target.address,resume_status:'saved_progress',current_verified:false},return_to:{page:'manage_networks',source_machine:source.safe,source_chain_id:8453,source_safe:source.address}};
  expect(exactAddChainContext(addRoute,context)).toBe(true); // Still NOT current owner/protection evidence.
  expect(exactAddChainContext(addRoute,{...context,source:{...context.source,safe:target.address}})).toBe(false);
  expect(exactAddChainContext(addRoute,{...context,return_to:{...context.return_to,source_machine:'another'}})).toBe(false);
 });
 it('matches exact pending batch identity without treating signatures or root state as execution',()=>{
  const status={safe:target.safe,safe_address:target.address,chain:'mainnet',chain_id:1,safe_tx_hash:hash,execution_status:'pending',local_root_active:false} as ReviewedBatchStatus;
  expect(exactReviewedStatus(addRoute,status)).toBe(true);expect(exactReviewedStatus(addRoute,{...status,safe_tx_hash:'0x'+'b'.repeat(64)})).toBe(false);expect(exactReviewedStatus(addRoute,{...status,safe_address:source.address})).toBe(false);expect(exactReviewedStatus(addRoute,{...status,safe:source.safe})).toBe(false);
 });
});
describe('approved owner shell uses controlled production panels',()=>{
 it('renders four top sections and approved Manage hierarchy, without fixture lifecycle state',()=>{
  const html=renderToStaticMarkup(<Console {...props({page:'settings',group:'safe',item:'owners-networks',scope:source})}/>);
  // Settings › Safes shows your Safes and your wallets.
  for(const text of ['Orbit','Portfolio','Activity','Settings','Your wallets','Your wallets',source.address])expect(html).toContain(text);expect(html).not.toContain('>Manage<');expect(html).not.toContain('>Policy<');
  expect(html).not.toContain('previewJourney');expect(html).not.toContain('Continue to sample');expect(consoleCall).not.toHaveBeenCalled();
 });
 it('keeps an unscoped Manage view explicit, without showing actionable settings for another Safe',()=>{const html=renderToStaticMarkup(<Console {...props({page:'settings',group:'safe',item:'owners-networks'})}/>);expect(html).toContain('Choose a wallet above');expect(html).not.toContain('data-console-panel="settings"');});
 it('selects Activity category and nested Settings from route',()=>{
  // Activity is the plain timeline; its Payments filter replaces the technical tabs (still one click away).
  const activity=renderToStaticMarkup(<Console {...props({page:'activity',section:'subscription_payments'})}/>);expect(activity).toContain('data-seg-option="payments"');expect(activity).toContain('Show the full technical log');
  const settings=renderToStaticMarkup(<Console {...props({page:'settings',group:'safe',item:'api-key',scope:source})}/>);expect(settings).toContain('<h3>Safe API key</h3>');
 });
 it('uses current pending content and typed watchdog slot, without inferring healthy protection',()=>{
  expect(renderToStaticMarkup(<Console {...props({page:'settings',group:'approvals',item:'mandate-proposals',scope:source})}/>)).toContain('Real pending proposal component slot');
  const html=renderToStaticMarkup(<Console {...props({page:'settings',group:'protection',item:'watchdog',scope:source})}/>);expect(html).toContain('unavailable');expect(html).not.toContain('protected successfully');
  const slot=vi.fn(()=> <p>Bound production watchdog component</p>);expect(renderToStaticMarkup(<Console {...props({page:'settings',group:'protection',item:'watchdog',scope:source})} adapters={{watchdog:slot}}/>)).toContain('Bound production watchdog');expect(slot).toHaveBeenCalledWith(source,expect.any(Function));
 });
 it('keeps exact review reference in the adapter and does not generate a replacement batch',()=>{const route:OwnerRoute={page:'settings',group:'approvals',item:'mandate-proposals',scope:source,review:{kind:'batch',safeTxHash:hash}};const review=vi.fn(()=> <p>Exact batch review</p>);expect(renderToStaticMarkup(<Console {...props(route)} adapters={{review}}/>)).toContain('Exact batch review');expect(review.mock.calls[0]?.length).toBe(1);expect(consoleCall).not.toHaveBeenCalled();});
 it('canonical roundtrip retains scoped Policy and Settings intent',()=>{for(const route of [{page:'settings',group:'permissions',item:'gas-top-ups',scope:source},{page:'settings',group:'safe',item:'recovery',scope:source}] as OwnerRoute[])expect(parseOwnerNavigation(serializeOwnerNavigation(route))).toEqual({kind:'route',route});});
});

describe('mounted package controls keep default Manage navigation valid',()=>{
 for(const section of [undefined,'packages'] as const){
  for(const filter of ['all','paid','installed','updates'] as const){
   it(`roundtrips ${filter} from ${section??'default Manage'} with the exact Safe and return context`,async()=>{
    vi.mocked(consoleCall).mockResolvedValue({packages:[],rejected:[],unpinned_curators:[],note:'Test catalog'});
    const route:OwnerRoute={page:'settings',group:'packages',item:'catalog',scope:source,returnTo:{page:'settings',group:'permissions',item:'gas-top-ups',scope:source}};
    const controls=props(route);let mounted!:ReactTestRenderer;
    try {
     await act(async()=>{mounted=create(<Console {...controls}/>);});
     const panel=mounted.root.findByProps({'data-console-panel':'packages'});
     await act(async()=>{panel.findByType('select').props.onChange({target:{value:filter}});});
     const next=(controls.navigate as ReturnType<typeof vi.fn>).mock.calls[0][0] as OwnerRoute;
     expect(controls.navigate).toHaveBeenCalledExactlyOnceWith({...route,packageQuery:undefined,packageFilter:filter},true);
     const url=navigationUrl({pathname:'/owner',search:'',hash:''},next);
     const restored=readNavigation(new URL(url,'http://localhost').search,networks);
     expect(restored.kind).toBe('route');if(restored.kind!=='route')throw new Error('Package filter route rejected');
     expect(restored.route.scope).toEqual(source);expect(restored.route.returnTo).toEqual(route.returnTo);
     await act(async()=>{mounted.update(<Console {...controls} route={restored.route}/>);});
     expect(mounted.root.findByProps({'data-console-panel':'packages'}).findByType('select').props.value).toBe(filter);
     await act(async()=>{mounted.root.findByProps({'data-console-panel':'packages'}).findByType('input').props.onChange({target:{value:' gas '}});});
     const searched=(controls.navigate as ReturnType<typeof vi.fn>).mock.calls[1][0] as OwnerRoute;
     expect(readNavigation(new URL(navigationUrl({pathname:'/owner',search:'',hash:''},searched),'http://localhost').search,networks)).toEqual({kind:'route',route:{...restored.route,packageQuery:' gas '}});
     expect(consoleCall).not.toHaveBeenCalledWith('install_package',expect.anything());
    } finally {if(mounted)await act(async()=>{mounted.unmount();});}
   });
  }
  it(`roundtrips a direct search and clearing it from ${section??'default Manage'}`,async()=>{
   vi.mocked(consoleCall).mockResolvedValue({packages:[],rejected:[],unpinned_curators:[],note:'Test catalog'});
   const controls=props({page:'settings',group:'packages',item:'catalog',scope:source});let mounted!:ReactTestRenderer;
   try {
    await act(async()=>{mounted=create(<Console {...controls}/>);});
    await act(async()=>{mounted.root.findByProps({'data-console-panel':'packages'}).findByType('input').props.onChange({target:{value:'Gas'}});});
    const next=(controls.navigate as ReturnType<typeof vi.fn>).mock.calls[0][0] as OwnerRoute;
    const parsed=parseOwnerNavigation(serializeOwnerNavigation(next));
    expect(parsed).toEqual({kind:'route',route:{page:'settings',group:'packages',item:'catalog',scope:source,packageFilter:'all',packageQuery:'Gas'}});
    if(parsed.kind!=='route')throw new Error('Package query route rejected');
    await act(async()=>{mounted.update(<Console {...controls} route={parsed.route}/>);});
    expect(mounted.root.findByProps({'data-console-panel':'packages'}).findByType('input').props.value).toBe('Gas');
    await act(async()=>{mounted.root.findByProps({'data-console-panel':'packages'}).findByType('input').props.onChange({target:{value:''}});});
    const cleared=(controls.navigate as ReturnType<typeof vi.fn>).mock.calls[1][0] as OwnerRoute;
    expect(parseOwnerNavigation(serializeOwnerNavigation(cleared))).toEqual({kind:'route',route:{page:'settings',group:'packages',item:'catalog',scope:source,packageFilter:'all'}});
   } finally {if(mounted)await act(async()=>{mounted.unmount();});}
  });
 }
});

describe('X2: Settings page, header badge and the seventeen items',()=>{
 const sub={packages:'What your agent can run',permissions:'Limits you have signed',protection:'Watching the wallet for you',approvals:'Waiting for you',safe:'Approval keys, networks, Safe API key'} as const;
 it('the Settings landing shows the five groups with their exact labels and sub-lines, and no Manage or Policy anywhere',()=>{
  const html=renderToStaticMarkup(<Console {...props({page:'settings',scope:source})}/>);
  // Settings opens on Safes, with its own sections in a subnav; what the agent may do lives under Rules (and Billing).
  for(const label of ['Wallets','Protection','Recovery','Connections','About Orbit'])expect(html).toContain(`>${label}</button>`);
  expect(html).toContain('data-settings-sub="safes"');
  for(const id of ['packages','permissions','approvals'] as const)expect(html).not.toContain(sub[id]);
  const rules=renderToStaticMarkup(<Console {...props({page:'settings',group:'permissions',item:'mandate',scope:source})}/>);
  for(const [id,label] of [['packages','Packages'],['permissions','Permissions'],['approvals','Approvals']] as const){expect(rules).toContain(`<strong>${label}</strong>`);expect(rules).toContain(sub[id]);}
  expect(rules).toContain('<p class="eyebrow">Rules</p>');expect(rules).not.toContain('>Subscription<');
  expect(html).toContain('aria-label="Settings sections"');expect(html).not.toContain('>Manage<');expect(html).not.toContain('>Policy<');expect(html).not.toMatch(/Manage\b/);expect(html).not.toMatch(/Policy\b/);
 });
 const expectations:[string,string,string][]=[
  ['packages','catalog','data-console-panel="packages"'],['packages','package-access','data-console-panel="package-access"'],
  ['permissions','mandate','Agent mandate'],['permissions','gas-top-ups','Fee top-ups'],['permissions','token-transfers','Token transfers'],['permissions','perp-markets','Hyperliquid Perps'],
  ['protection','watchdog','Watchdog controls are unavailable in this build'],['protection','on-chain-limits','On-chain controls are unavailable in this build'],
  ['approvals','pending-changes','Pending changes are unavailable in this build'],['approvals','mandate-proposals','Real pending proposal component slot'],
  ['safe','owners-networks','Your wallets'],['safe','add-network','data-console-panel="add-network"'],['safe','endpoints','Reading network settings'],['safe','recovery','Save your backup.'],['safe','feeds-swappers','Price feeds'],['safe','api-key','<h3>Safe API key</h3>'],
 ];
 it.each(expectations)('settings / %s / %s mounts its panel',(group,item,marker)=>{
  const html=renderToStaticMarkup(<Console {...props({page:'settings',group:group as never,item:item as never,scope:source})}/>);
  expect(html).toContain(marker);
  // Billing is one page; every other area keeps its group and item navigation.
  // Settings' own items sit in its subnav, the current section marked.
  if(group==='safe'||group==='protection')expect(html).toMatch(/v-subnav[^]*?aria-current="page"/);else expect(html).toContain(`aria-pressed="true"`);
 });
 // A package that needs a paid plan (catalog) and the Rules plan move open Change plan with
 // that plan picked; the route is a real, serialisable one.
 it('a plan purchase from the catalog or Rules opens Change plan with the plan picked',()=>{
  expect(planRoute('pro',source)).toEqual({page:'billing',section:'plans',planPick:'pro',scope:source});
  expect(planRoute('basic')).toEqual({page:'billing',section:'plans',planPick:'basic'});
  expect(planRoute('free',source)).toEqual({page:'billing',section:'plans',scope:source});
  expect(parseOwnerNavigation(serializeOwnerNavigation(planRoute('pro',source)))).toEqual({kind:'route',route:planRoute('pro',source)});
 });
 // A saved link to the old subscription screen opens Billing (Change plan with its plan), never the panel.
 it('settings / packages / subscription opens Billing, not the old subscription screen',async()=>{
  for(const [planPick,expected] of [[undefined,{page:'billing',scope:source}],['pro',{page:'billing',section:'plans',planPick:'pro',scope:source}]] as const){
   const navigate=vi.fn();let view!:ReactTestRenderer;
   await act(async()=>{view=create(<Console {...props({page:'settings',group:'packages',item:'subscription',scope:source,...(planPick?{planPick}:{})})} navigate={navigate}/>);});
   expect(navigate).toHaveBeenCalledWith(expected,true);
   expect(JSON.stringify(view.toJSON())).not.toMatch(/Your subscription|Not entitled|Status reported/);
   view.unmount();
  }
 });
 it('the Home badge is absent with nothing pending and shows the count otherwise',()=>{
  const side=(waiting:number)=>renderToStaticMarkup(<Sidebar current="portfolio" onNavigate={()=>{}} onClose={()=>{}} waiting={waiting}/>);
  expect(side(0)).not.toContain('v-count');
  // The count sits on Overview.
  for(const count of [1,2])expect(side(count)).toMatch(new RegExp(`data-sidebar-item="home"[^]*?<span class="v-count" aria-label="${count} waiting for you">${count}</span>`));
  const navigate=vi.fn();const html=renderToStaticMarkup(<Console {...props({page:'portfolio',scope:source})} navigate={navigate} pendingCount={3}/>);expect(html).toContain('>3</span>');
 });
 it('Setup shows only while onboarding is unfinished and the network is not retired; Add a network sits once under Safe',()=>{
  const open=renderToStaticMarkup(<Console {...props({page:'settings',group:'safe',item:'owners-networks',scope:source})}/>);
  expect(open).toContain('>Setup<');expect((open.match(/>Add a network</g)??[]).length).toBe(1);
  const retired=renderToStaticMarkup(<Console {...props({page:'settings',group:'safe',item:'owners-networks',scope:source})} setupRetired/>);
  expect(retired).not.toContain('>Setup<');expect(retired).toContain('Setup is not available for this network');
  const packages=renderToStaticMarkup(<Console {...props({page:'settings',group:'packages',item:'catalog',scope:source})}/>);
  expect(packages).not.toContain('>Add a network<');
 });
});

describe('0.1.5 Packages page and the old Agent page',()=>{
 it('Packages renders its own page for the chosen Safe under its own heading',()=>{
  const html=renderToStaticMarkup(<Console {...props({page:'packages',scope:source})}/>);
  expect(html).toContain('<h1>Packages</h1>');expect(html).toContain('data-page="packages"');expect(html).toContain('Reading the list');
  expect(html).toMatch(/data-sidebar-item="packages" aria-current="page"/);
 });
 it('Packages with All Safes shows every Safe, and says so when there is none',()=>{
  expect(renderToStaticMarkup(<Console {...props({page:'packages'})}/>)).toContain('data-page="packages"');
  const none=renderToStaticMarkup(<Console {...props({page:'packages'})} safes={[]} scopes={[]}/>);
  expect(none).toContain('Your packages appear once your wallet is set up.');expect(none).not.toContain('Reading the list');
 });
 it('passes the configured Safes to the top bar switcher',()=>{
  const html=renderToStaticMarkup(<Console {...props({page:'home'})}/>);
  expect(html).toContain('data-switcher="safes"');expect(html).toContain('All chains');
 });
 it('an old Agent page link opens Overview',()=>{
  const restored=readNavigation('?nav_v=1&nav_page=agent&token=PRIVATE',networks);
  expect(restored).toEqual({kind:'route',route:{page:'home'}});
  if(restored.kind!=='route')throw new Error('Agent link rejected');
  const html=renderToStaticMarkup(<Console {...props(restored.route)}/>);
  expect(html).toMatch(/data-sidebar-item="home" aria-current="page"/);expect(html).not.toContain('data-sidebar-item="agent"');
 });
});
