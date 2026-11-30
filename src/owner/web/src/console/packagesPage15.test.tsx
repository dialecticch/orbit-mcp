// Packages page: tabs, plan tags, "Needs <plan>", tokens, a package's own page, and what Remove says. Add stages through the
// catalog's own install, one Safe at a time.
import {renderToStaticMarkup} from 'react-dom/server';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,expect,it,vi,beforeEach} from 'vitest';
vi.mock('../api',async orig=>({...(await orig<typeof import('../api')>()),consoleCall:vi.fn(),getBillingRead:vi.fn()}));
import {consoleCall,getBillingRead} from '../api';
import type {PackageRow} from './PackagesPanel';
import {PackageDetailView,PackagesPage,PackagesView,removeTrouble,type PackagesViewProps} from './PackagesPage';
import {browseAction,currentPlanRank,needsPlan,packagePositions,packageView,positionValue,positionsWithValue,tokenLines} from './packagesModel';
import {parseOwnerNavigation,serializeOwnerNavigation,type OwnerRoute} from './ownerNavigation';
import {scopedRoute,sidebarItemOf} from './sidebarModel';
import {chainName} from './ChainIcon';

const base={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const eth={safe:'eth-safe',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
const row=(over:Partial<PackageRow>):PackageRow=>({package_id:'dialectic/x',version:'0.2.0',name:'X',curator:{id:'dialectic',pubkey:'k'},content_only:false,installed_on:[],update_available:false,chains:[8453,1],access_min_tier:'free',requires_paid_entitlement:false,...over});
const usdYield=row({package_id:'dialectic/usd-yield',name:'USD Yield',description:'Earns on your dollars.',access_min_tier:'basic',requires_paid_entitlement:true,installed_on:['base-safe'],update_available:true,version:'0.4.2'});
const borrow=row({package_id:'dialectic/borrow',name:'Borrow',access_min_tier:'pro',requires_paid_entitlement:true});
const hedger=row({package_id:'dialectic/perp-hedger',name:'Perp Hedger',access_min_tier:null,chains:[999]});
const detail={
 installed_on:[{safe:'base-safe',version:'0.4.1',update_available:true}],
 manifest:{chains:{'8453':{positions:[{positionId:'aave-usdc-supply',protocol:'Aave',vars:{label:'Lending USDC'}}],runtime_requirements:[{type:'feed_route'},{type:'feed_route'},{type:'swapper'}]},'1':{positions:[{positionId:'aave-usdc-eth',vars:{label:'Lending USDC on Ethereum'}}]}}},
 declared_actions:{'8453':{status:'complete',positions:[{position_id:'aave-usdc-supply',actions:[{name:'lend_to_market'},{name:'withdraw_from_market'}]}]}},
 tokens:[{chain_id:8453,address:'0x'+'b'.repeat(40),symbol:'USDC',used_by_positions:['aave-usdc-supply']},{chain_id:8453,address:'0x'+'0'.repeat(40),symbol:'ETH',used_by_positions:[]},{chain_id:1,address:'0x'+'a'.repeat(40),symbol:'USDC',used_by_positions:[]}],
};
const portfolio={safes:[{safe:'base-safe',positions:[{position_id:'aave-usdc-supply',value:'4025.55'}]}]};
const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/&#x27;/g,"'").replace(/\s+/g,' ');
const views=[usdYield,borrow,hedger].map(r=>packageView(r,[base,eth]));
const viewProps=(over:Partial<PackagesViewProps>={}):PackagesViewProps=>({views,failed:false,onRetry:()=>{},tab:'installed',onTab:()=>{},rank:1,details:{'dialectic/usd-yield':detail},busy:{},notes:{},onOpen:()=>{},onAdd:()=>{},onNeedsPlan:()=>{},onReview:()=>{},...over});

describe('packages model',()=>{
 it('shows no plan when the manifest did not say, never Free',()=>{
  const v=packageView(hedger,[base]);
  expect(v.tier).toBeNull();expect(needsPlan(v,0)).toBeNull();
  expect(text(renderToStaticMarkup(<PackagesView {...viewProps({tab:'browse',views:[v]})}/>))).not.toMatch(/\bFree\b/);
 });
 it('needs a plan only above the current one, and never when the plan is unknown',()=>{
  const v=packageView(borrow,[base]);
  expect(needsPlan(v,1)).toBe('pro');expect(needsPlan(v,2)).toBeNull();expect(needsPlan(v,null)).toBeNull();
  expect(browseAction(v,1,chainName)).toEqual({kind:'needs',tier:'pro'});
  expect(browseAction(packageView(usdYield,[base,eth]),1,chainName)).toMatchObject({kind:'add',label:'Add to Ethereum'});
 });
 it('reads the current plan from get_plans first, then the billing read; an ended plan is Free',()=>{
  const plans={tiers:[],packages:[],source:'signed_catalog' as const};
  expect(currentPlanRank({...plans,current:{tier:'pro',state:'current',next_payment_due:null}},null)).toBe(2);
  expect(currentPlanRank({...plans,current:{tier:'pro',state:'ended',next_payment_due:null}},null)).toBe(0);
  expect(currentPlanRank({...plans,current:{tier:null,state:'not_read',next_payment_due:null}},null)).toBeNull();
  const b={plan:'Basic',state:'current',state_words:'',next_payment_due:null,auto_renew:{on:false,words:''},status_line:null,notices:[]};
  expect(currentPlanRank(null,b)).toBe(1);expect(currentPlanRank(null,{...b,state:'ended'})).toBe(0);expect(currentPlanRank(null,null)).toBeNull();
 });
 it('joins value on (Safe, position) and counts any non-zero value',()=>{
  expect(positionValue(portfolio,'base-safe','aave-usdc-supply')).toBe(4025.55);
  expect(positionValue(portfolio,'base-safe','other')).toBe(0);
  expect(positionValue(portfolio,'eth-safe','aave-usdc-supply')).toBeNull();
  expect(positionsWithValue(detail,[base],portfolio)).toEqual([{name:'Lending USDC',chainId:8453,value:4025.55}]);
  expect(positionsWithValue(detail,[base],{safes:[{safe:'base-safe',positions:[{position_id:'aave-usdc-supply',value:'0.000001'}]}]})).toHaveLength(1);
  expect(Object.fromEntries(packagePositions(detail).map(p=>[p.positionId,p.actions]))).toEqual({'aave-usdc-supply':['Lend','Withdraw'],'aave-usdc-eth':null});
 });
 it('lists tokens only from the signed list, and says when there is none yet',()=>{
  expect(tokenLines([{name:'USD Yield',detail:{manifest:{}},chains:[8453]}])).toEqual({available:false,rows:[]});
  const t=tokenLines([{name:'USD Yield',detail,chains:[8453]}]);
  expect(t.rows.map(r=>[r.symbol,r.native])).toEqual([['ETH',true],['USDC',false]]);
 });
});

describe('Packages page',()=>{
 it('has three tabs and opens on Installed, with the update notice and plan tags',()=>{
  const html=renderToStaticMarkup(<PackagesView {...viewProps()}/>),t=text(html);
  expect([...html.matchAll(/data-seg-option="([a-z]+)"/g)].map(m=>m[1])).toEqual(['installed','tokens','browse']);
  expect(t).toContain('USD Yield 0.4.2 is ready.');expect(t).toContain('Review update');
  expect(t).toContain('Can add Ethereum');expect(t).toContain('Basic');
  expect(html).toContain('data-package-row="dialectic/usd-yield"');expect(html).not.toContain('data-package-row="dialectic/borrow"');
 });
 it('Browse says Needs Pro for a package above the plan and sends it to Change plan',async()=>{
  const onNeedsPlan=vi.fn(),onAdd=vi.fn();let view!:ReactTestRenderer;
  await act(async()=>{view=create(<PackagesView {...viewProps({tab:'browse',onNeedsPlan,onAdd})}/>);});
  const card=view.root.findByProps({'data-package-card':'dialectic/borrow'});
  await act(async()=>card.findAllByType('button').find(b=>b.children.join('')==='Needs Pro')!.props.onClick());
  expect(onNeedsPlan).toHaveBeenCalledWith('pro');
  const yieldCard=view.root.findByProps({'data-package-card':'dialectic/usd-yield'});
  await act(async()=>yieldCard.findAllByType('button').find(b=>b.children.join('')==='Add to Ethereum')!.props.onClick());
  expect(onAdd).toHaveBeenCalledWith(expect.objectContaining({name:'USD Yield'}),[eth]);
 });
 it('Tokens shows the full contract with copy, and the network’s own coin',()=>{
  const t=text(renderToStaticMarkup(<PackagesView {...viewProps({tab:'tokens'})}/>));
  expect(t).toContain('0x'+'b'.repeat(40));expect(t).toContain('Network’s own coin');expect(t).toContain('USD Yield');
  expect(t).not.toContain('0x'+'a'.repeat(40)); // Ethereum isn't installed for this package
  const none=text(renderToStaticMarkup(<PackagesView {...viewProps({tab:'tokens',details:{'dialectic/usd-yield':{manifest:{}}}})}/>));
  expect(none).toContain('The token list for each network isn’t available yet.');
 });
 it('says when the list could not be read',()=>{
  expect(text(renderToStaticMarkup(<PackagesView {...viewProps({views:null,failed:true})}/>))).toContain('We couldn’t read the list just now.');
 });
});

describe('a package’s own page',()=>{
 const v=packageView(usdYield,[base,eth]);
 const props={view:v,detail,portfolio,rank:1,busy:false,note:null,onBack:()=>{},onAdd:()=>{},onUpdate:()=>{},onNeedsPlan:()=>{},onLimits:()=>{},onReview:()=>{},onPortfolio:()=>{}};
 it('shows positions with value, tokens per network and what else it sets',()=>{
  const t=text(renderToStaticMarkup(<PackageDetailView {...props}/>));
  for(const w of ['Signed by Dialectic · version 0.4.2.','Lending USDC','Aave','Lend, Withdraw','$4,025.55','Not added','Price feeds: 2 on Base','Swap routes: 1 on Base','Set per network in on-chain limits','Update to 0.4.2','Add to Ethereum','Remove'])expect(t).toContain(w);
 });
 it('without the token list (0.1.4) there is no Tokens card, rather than a placeholder per network (review M9)',()=>{
  const bare={...(detail as Record<string,unknown>)};delete bare.tokens;
  const t=text(renderToStaticMarkup(<PackageDetailView {...props} detail={bare}/>));
  expect(t).not.toContain('Not available yet');expect(t).not.toContain('Your agent can hold and swap these');
  expect(text(renderToStaticMarkup(<PackageDetailView {...props}/>))).toContain('Your agent can hold and swap these');
 });
 it('Remove says the agent can’t touch the positions, warns about value, and doesn’t pretend to run',async()=>{
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<PackageDetailView {...props}/>);});
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Remove')!.props.onClick());
  const panel=text(renderToStaticMarkup(<>{view.root.findByProps({'data-remove-panel':true}).props.children}</>));
  expect(panel).toContain('After this runs, your agent can’t touch these positions, not even to exit.');
  expect(panel).toContain('This position still holds value: Lending USDC on Base ($4,025.55).');
  expect(panel).toContain('Removing isn’t available on this page yet.');
  expect(view.root.findAllByProps({'data-holds-value':true}).length).toBe(1);
 });
 it('no value warning when the positions are empty',async()=>{
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<PackageDetailView {...props} portfolio={{safes:[{safe:'base-safe',positions:[]}]}}/>);});
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Remove')!.props.onClick());
  expect(view.root.findAllByProps({'data-holds-value':true}).length).toBe(0);
 });
 it('Update goes to every Safe with an older version',async()=>{
  const onUpdate=vi.fn();let view!:ReactTestRenderer;
  await act(async()=>{view=create(<PackageDetailView {...props} onUpdate={onUpdate}/>);});
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Update to 0.4.2')!.props.onClick());
  expect(onUpdate).toHaveBeenCalledWith([base]);
 });
});

describe('Add stages through the catalog’s own install',()=>{
 beforeEach(()=>{vi.mocked(consoleCall).mockReset();vi.mocked(getBillingRead).mockReset();});
 it('installs and stages one permissions change per network, then says it is ready to approve',async()=>{
  const free=row({package_id:'dialectic/starter',name:'Starter',installed_on:[]});
  vi.mocked(getBillingRead).mockRejectedValue(new Error('no'));
  vi.mocked(consoleCall).mockImplementation(async (tool:string)=>{
   if(tool==='list_packages')return {packages:[free],rejected:[],unpinned_curators:[],note:'',catalog:null};
   if(tool==='get_plans'){throw Object.assign(new Error('unknown'),{status:404});}
   if(tool==='get_package')return {manifest:{chains:{}}};
   if(tool==='install_package')return {package_id:free.package_id};
   throw new Error(tool);
  });
  const stage=vi.fn(async()=>{});let view!:ReactTestRenderer;
  await act(async()=>{view=create(<PackagesPage route={{page:'packages'}} scopes={[base,eth]} navigate={vi.fn()} stage={stage}/>);});
  await act(async()=>view.root.findAllByType('button').find(b=>b.props['data-seg-option']==='browse')!.props.onClick());
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Add')!.props.onClick());
  expect(vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='install_package').map(c=>c[1])).toEqual([{safe:'base-safe',package_id:'dialectic/starter'},{safe:'eth-safe',package_id:'dialectic/starter'}]);
  expect(stage.mock.calls).toEqual([[base,{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/starter']}],[eth,{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/starter']}]]);
  expect(JSON.stringify(view.toJSON())).toContain('one transaction for each network');
 });
});

describe('Packages and Change plan routes',()=>{
 it('a package’s page survives the address bar with or without a Safe, and keeps it across Safes',()=>{
  for(const route of [{page:'packages',packageId:'dialectic/usd-yield'},{page:'packages',packageId:'dialectic/usd-yield',scope:base}] as OwnerRoute[])
   expect(parseOwnerNavigation(serializeOwnerNavigation(route))).toEqual({kind:'route',route});
  expect(scopedRoute({page:'packages',packageId:'dialectic/usd-yield',scope:base},eth)).toEqual({page:'packages',packageId:'dialectic/usd-yield',scope:eth});
 });
 it('Change plan is Billing’s sub-page, with an optional plan, and nowhere else',()=>{
  const route:OwnerRoute={page:'billing',section:'plans',planPick:'pro'};
  expect(parseOwnerNavigation(serializeOwnerNavigation(route))).toEqual({kind:'route',route});
  expect(sidebarItemOf(route)).toBe('billing');
  expect(parseOwnerNavigation('?nav_v=1&nav_page=home&nav_plan=pro').kind).toBe('recovery');
  expect(parseOwnerNavigation('?nav_v=1&nav_page=billing&nav_section=plans&nav_plan=free').kind).toBe('recovery');
 });
 it('the old catalog highlights Packages in the sidebar',()=>{
  expect(sidebarItemOf({page:'settings',group:'packages',item:'catalog'})).toBe('packages');
 });
});

describe('B13: the owner sees Dialectic\'s signed summary, never the technical description',()=>{
 it('shows owner_summary when the catalog signs one',()=>{
  const v=packageView({...usdYield,owner_summary:'Earns on your dollars through lending, vaults and stable pools.'} as typeof usdYield,[base]);
  expect(v.description).toBe('Earns on your dollars through lending, vaults and stable pools.');
 });
 it('never falls back to the manifest description',()=>{
  const v=packageView({...usdYield,description:'USDC.approve(receiver, price)'},[base]);
  expect(v.description).toBeNull();
 });
});

describe('B10: Remove and Update stage the Safe’s permissions change',()=>{
 const store=new Map<string,string>();
 beforeEach(()=>{
  vi.mocked(consoleCall).mockReset();vi.mocked(getBillingRead).mockReset();store.clear();
  vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>{store.set(k,v);},removeItem:(k:string)=>{store.delete(k);}});
  vi.mocked(getBillingRead).mockRejectedValue(new Error('no'));
  vi.mocked(consoleCall).mockImplementation(async (tool:string)=>{
   if(tool==='list_packages')return {packages:[usdYield],rejected:[],unpinned_curators:[],note:'',catalog:null};
   if(tool==='get_plans')throw Object.assign(new Error('unknown'),{status:404});
   if(tool==='get_package')return detail;
   if(tool==='get_portfolio')return portfolio;
   if(tool==='install_package')return {package_id:usdYield.package_id};
   throw new Error(tool);
  });
 });
 const REMOVAL={kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],remove_package_ids:['dialectic/usd-yield']};
 const open=async(stage:(...a:unknown[])=>Promise<void>,navigate=vi.fn())=>{
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<PackagesPage route={{page:'packages',packageId:'dialectic/usd-yield'}} scopes={[base,eth]} navigate={navigate} stage={stage as never}/>);});
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Remove')!.props.onClick());
  return view;
 };
 const confirmRemove=(view:ReactTestRenderer)=>act(async()=>view.root.findByProps({'data-remove-panel':true}).findAllByType('button').find(b=>b.children.join('')==='Remove')!.props.onClick());
 it('Remove stages one removal on each Safe it is installed on, then opens Changes to approve',async()=>{
  const stage=vi.fn(async()=>{}),navigate=vi.fn();
  const view=await open(stage,navigate);
  const panel=text(renderToStaticMarkup(<>{view.root.findByProps({'data-remove-panel':true}).props.children}</>));
  expect(panel).toContain('You approve the removal with your approval keys in the Safe app');
  expect(panel).not.toContain('isn’t available on this page');
  await confirmRemove(view);
  expect(stage.mock.calls).toEqual([[base,REMOVAL]]);
  expect(navigate).toHaveBeenCalledWith({page:'changes'});
 });
 it('a removal refused because positions hold value is kept for the tray to confirm, and Changes opens',async()=>{
  const refusal=Object.assign(new Error('positions hold value'),{status:400,body:{data:{code:'positions_hold_value',positions:[{safe:'base-safe',position_id:'aave-usdc-supply',value:'4025.55'}]}}});
  const stage=vi.fn(async()=>{throw refusal;}),navigate=vi.fn();
  await confirmRemove(await open(stage,navigate));
  const held=JSON.parse(store.get('orbit.changes.held.v1')??'[]');
  expect(held).toHaveLength(1);
  expect(held[0].intent).toEqual(REMOVAL);
  expect(navigate).toHaveBeenCalledWith({page:'changes'});
 });
 it('any other refusal says nothing changed, never a code, and stays on the page',async()=>{
  const stage=vi.fn(async()=>{throw Object.assign(new Error('invalid_params'),{status:400});}),navigate=vi.fn();
  const view=await open(stage,navigate);await confirmRemove(view);
  expect(JSON.stringify(view.toJSON())).toContain('This removal couldn’t be added.');
  expect(JSON.stringify(view.toJSON())).toContain('Nothing changed. Try again, or ask your agent in chat.');
  expect(JSON.stringify(view.toJSON())).not.toContain('invalid_params');
  expect(navigate).not.toHaveBeenCalled();
 });
 it('Update installs the new version, then stages the permissions change with update: true',async()=>{
  const free={...usdYield,requires_paid_entitlement:false,access_min_tier:null};
  const prior=vi.mocked(consoleCall).getMockImplementation()!;
  vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>tool==='list_packages'?{packages:[free],rejected:[],unpinned_curators:[],note:'',catalog:null}:prior(tool,args as never));
  const stage=vi.fn(async()=>{});let view!:ReactTestRenderer;
  await act(async()=>{view=create(<PackagesPage route={{page:'packages',packageId:'dialectic/usd-yield'}} scopes={[base,eth]} navigate={vi.fn()} stage={stage}/>);});
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Update to 0.4.2')!.props.onClick());
  expect(vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='install_package').map(c=>c[1])).toEqual([{safe:'base-safe',package_id:'dialectic/usd-yield'}]);
  expect(stage.mock.calls).toEqual([[base,{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/usd-yield'],update:true}]]);
 });
});

describe('B10 staging refusals read plainly',()=>{
 it('package_in_both_lists and package_not_installed have their own sentence; anything else falls back',()=>{
  const e=(code:string)=>Object.assign(new Error(code),{status:400,body:{error:code,code:-32602,data:{code}}});
  expect(removeTrouble(e('package_in_both_lists')).sentence).toContain('also being added or updated');
  expect(removeTrouble(e('package_not_installed')).sentence).toBe('This package isn’t installed on that wallet any more. Nothing changed.');
  expect(removeTrouble(e('something_else')).sentence).toBe('Nothing changed. Try again, or ask your agent in chat.');
 });
});
