import {describe,expect,it,vi} from 'vitest';
import {OWNER_SECTIONS,SETTINGS_GROUPS,canonicalLocation,canonicalRoute,legacySettingsTarget,initialOwnerSection,parseOwnerNavigation,parseLegacySetupChain,serializeOwnerNavigation,resolveOwnerNavigation,reduceOwnerNavigation,reviewedBatchIdentity,type OwnerRoute,type SafeScope,type NavigationSnapshot} from './ownerNavigation';
import {SIDEBAR_ITEMS,sidebarRoute} from './sidebarModel';
const source:SafeScope={safe:'base-primary',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const destination:SafeScope={safe:'ethereum-primary',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
const hash='0x'+'a'.repeat(64);
const snapshot:NavigationSnapshot={networks:[{chain:'base',chain_id:8453},{chain:'mainnet',chain_id:1}],safes:[{name:source.safe,chain:source.chain,safe:source.address},{name:destination.safe,chain:destination.chain,safe:destination.address}],catalog:[{package_id:'dialectic/usd-yield',name:'Current catalog name',curator:{id:'dialectic'},tier:'pro',chains:[8453]}]};
const packageReturn:OwnerRoute={page:'settings',group:'packages',item:'subscription',scope:source,packageId:'dialectic/usd-yield',returnTo:{page:'settings',group:'packages',item:'catalog',scope:source,packageFilter:'updates',packageQuery:'USDC yield'}};
const addChain:OwnerRoute={page:'setup',section:'approval',scope:destination,review:{kind:'batch',safeTxHash:hash},journey:{kind:'add-chain',source,destination:{chain:destination.chain,chainId:1,scope:destination},returnTo:'onboarding_completion'},returnTo:{page:'setup',section:'complete',scope:source}};
function parsed(route:OwnerRoute){return parseOwnerNavigation(serializeOwnerNavigation(route));}
function codes(result:ReturnType<typeof parseOwnerNavigation>|ReturnType<typeof resolveOwnerNavigation>){return result.kind==='recovery'?result.issues.map(i=>i.code):[];}
describe('canonical navigation identity and history',()=>{
 it('sends every old management alias to Settings',()=>{expect(initialOwnerSection('console')).toBe('settings');expect(initialOwnerSection('manage')).toBe('settings');expect(initialOwnerSection('policy')).toBe('settings');expect(initialOwnerSection('activity')).toBe('activity');expect(initialOwnerSection(null)).toBe('home');expect(initialOwnerSection('portfolio')).toBe('portfolio');expect(initialOwnerSection('agent')).toBe('home');expect(initialOwnerSection('packages')).toBe('packages');});
 it('distinguishes unscoped landing from unknown route',()=>{expect(parseOwnerNavigation('?token=PRIVATE')).toEqual({kind:'entry'});expect(codes(parseOwnerNavigation('?tab=not-a-page'))).toContain('unknown_page');});
 it.each(['home','packages','portfolio','activity','rules','billing','settings','approvals','setup'] as const)('roundtrips %s',page=>{expect(parsed({page})).toEqual({kind:'route',route:{page}});});
 // The Agent page is gone. Saved links to it open Overview (the home page), scoped or not.
 it('sends old Agent page links to Overview',()=>{
  expect(parseOwnerNavigation('?nav_v=1&nav_page=agent')).toEqual({kind:'route',route:{page:'home'}});
  expect(parseOwnerNavigation('?tab=agent&token=PRIVATE')).toEqual({kind:'route',route:{page:'home'}});
  const scoped=`?nav_v=1&nav_page=agent&nav_safe=${source.safe}&nav_chain=base&nav_chain_id=8453&nav_address=${source.address}`;
  expect(parseOwnerNavigation(scoped)).toEqual({kind:'route',route:{page:'home',scope:source}});
  expect(parseOwnerNavigation('?nav_v=1&nav_page=home&nav_back_page=agent')).toEqual({kind:'route',route:{page:'home',returnTo:{page:'home'}}});
 });
 it('Packages is a page that keeps its Safe through the address bar',()=>{
  expect(parsed({page:'packages',scope:source})).toEqual({kind:'route',route:{page:'packages',scope:source}});
  expect(parseOwnerNavigation('?nav_v=1&nav_page=packages')).toEqual({kind:'route',route:{page:'packages'}});
  // Catalog filters stay on the Settings catalog route that owns them.
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=packages&nav_filter=paid'))).toContain('invalid_filter');
 });
 // Every sidebar page is an owner section the shell renders.
 it('every sidebar item routes to a page of the new frame',()=>{for(const {id} of SIDEBAR_ITEMS){const route=sidebarRoute(id);expect(OWNER_SECTIONS).toContain(route.page);expect(parsed({page:route.page})).toEqual({kind:'route',route:{page:route.page}});}expect([...OWNER_SECTIONS].sort()).toEqual(SIDEBAR_ITEMS.map(i=>i.id).sort());});
 it.each(['actions','operations','subscription_payments','safe_events','mandate_events'] as const)('retains Activity filter %s',section=>{expect(parsed({page:'activity',section,scope:source})).toEqual({kind:'route',route:{page:'activity',section,scope:source}});});
 it('retains nested settings and policy views',()=>{for(const route of [{page:'settings',group:'safe',item:'api-key',scope:source},{page:'settings',group:'protection',item:'watchdog',scope:source}] as OwnerRoute[])expect(parsed(route)).toEqual({kind:'route',route});});
 it('roundtrips subscription-to-package intent with filters and exact scope',()=>{expect(parsed(packageReturn)).toEqual({kind:'route',route:packageReturn});});
 it('roundtrips add-chain approval and both return paths',()=>{
   expect(parsed(addChain)).toEqual({kind:'route',route:addChain});
   const manage:OwnerRoute={...addChain,journey:{...addChain.journey as Extract<OwnerRoute['journey'],{kind:'add-chain'}>,returnTo:'manage_networks'},returnTo:{page:'settings',group:'safe',item:'owners-networks',scope:source}};
   expect(parsed(manage)).toEqual({kind:'route',route:manage});
 });
 it('keeps source before destination choice and keeps new destination distinct from configured scope',()=>{
   const route:OwnerRoute={page:'setup',section:'network',journey:{kind:'add-chain',source,returnTo:'manage_networks'}};
   expect(parsed(route)).toEqual({kind:'route',route});
   expect(parsed({...route,journey:{...route.journey as Extract<OwnerRoute['journey'],{kind:'add-chain'}>,destination:{chain:'mainnet',chainId:1}}}).kind).toBe('route');
 });
 it('returns exact existing reviewed batch DTO without execution inference',()=>{expect(reviewedBatchIdentity(addChain)).toEqual({safe:destination.safe,expected_safe:destination.address,expected_chain_id:1,safe_tx_hash:hash});expect(reviewedBatchIdentity(packageReturn)).toBeNull();});
 it.each(['proposal','checkout'] as const)('preserves opaque %s ID but requires server resolver',kind=>{
   const route:OwnerRoute={page:'approvals',scope:source,review:{kind,id:'existing-reference-123'}};
   expect(parsed(route)).toEqual({kind:'route',route});expect(codes(resolveOwnerNavigation(route,snapshot))).toContain('review_unavailable');
 });
 it('restores every URL on reload, back and forward; invalidates in-flight read revisions',()=>{
   const urls=[serializeOwnerNavigation(packageReturn),serializeOwnerNavigation(addChain),serializeOwnerNavigation({page:'settings',group:'approvals',item:'mandate-proposals',scope:destination})];
   let state={revision:0,current:parseOwnerNavigation('')};
   for(const search of [urls[0],urls[1],urls[2],urls[1],urls[0],urls[1]]){
     const before=state.revision;state=reduceOwnerNavigation(state,{type:'popstate',search});
     expect(state.current).toEqual(parseOwnerNavigation(search));expect(state.revision).toBe(before+1);
     expect(reduceOwnerNavigation(state,{type:'reload',search}).current).toEqual(state.current);
   }
 });
 it('does not carry credentials, signature material, host URL or unknown object fields into route/state',()=>{
   const url=serializeOwnerNavigation(packageReturn)+'&token=PRIVATE&signature=PRIVATE&rpc=https%3A%2F%2Fsecret';
   const result=parseOwnerNavigation(url);expect(result).toEqual({kind:'route',route:packageReturn});
   expect(JSON.stringify(reduceOwnerNavigation({revision:0,current:{kind:'entry'}},{type:'reload',search:url}))).not.toContain('PRIVATE');
   expect(serializeOwnerNavigation({...packageReturn,token:'PRIVATE'} as OwnerRoute)).not.toContain('PRIVATE');
 });
 it('canonicalizes addresses without changing configured machine spelling',()=>{
   const route:OwnerRoute={page:'settings',group:'approvals',item:'pending-changes',scope:{...source,safe:'My Safe',address:'0x'+'A'.repeat(40)}};
   expect(parsed(route)).toEqual({kind:'route',route:{...route,scope:{...route.scope!,address:'0x'+'a'.repeat(40)}}});
 });
});
describe('malformed and ambiguous route recovery',()=>{
 const base=serializeOwnerNavigation({page:'settings',group:'permissions',item:'gas-top-ups',scope:source});
 it.each([
   ['duplicate scope',base+'&nav_safe=other','ambiguous'],
   ['identical duplicate',base+'&nav_safe='+source.safe,'ambiguous'],
   ['unknown key',base+'&nav_unknown=1','unknown_field'],
   ['unknown version',base.replace('nav_v=1','nav_v=2'),'unsupported_version'],
   ['mixed old route',base+'&chain=base','mixed_legacy_route'],
   ['incomplete scope',base.replace(/&nav_address=[^&]+/,''),'incomplete_scope'],
   ['zero address',base.replace(source.address,'0x'+'0'.repeat(40)),'invalid_scope'],
   ['unsafe integer',base.replace('8453','9007199254740992'),'invalid_scope'],
   ['wrong item',base.replace('nav_item=gas-top-ups','nav_item=bogus'),'invalid_item'],
   ['legacy wrong section','?nav_v=1&nav_page=policy&nav_section=packages','invalid_section'],
   ['group without a page that has groups',base.replace('nav_page=settings','nav_page=portfolio'),'invalid_group'],
   ['orphan destination',base+'&nav_destination_chain=base&nav_destination_chain_id=8453','orphan_journey_fields'],
   ['partial reference',base+'&nav_review_kind=batch','invalid_review_reference'],
 ])('refuses %s',(_name,url,code)=>{expect(codes(parseOwnerNavigation(url))).toContain(code);});
 it('rejects unsupported legacy scope and fixture links instead of opening another Safe',()=>{
   for(const search of ['?safe=missing','?chain=base&safe=missing','?flow=add-chain&source=sample','?nav_v=1&nav_page=manage&source=sample']) expect(codes(parseOwnerNavigation(search))).toContain('unsupported_legacy_scope');
 });
 it('refuses a scoped return that drops Safe identity',()=>{expect(()=>serializeOwnerNavigation({...packageReturn,returnTo:{page:'settings',group:'packages',item:'catalog'}})).toThrow();});
 it('never falls through prototype property names as pages',()=>{expect(codes(parseOwnerNavigation('?tab=constructor'))).toContain('unknown_page');expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=__proto__'))).toContain('unknown_page');});
 it('rejects invalid or misplaced package filters',()=>{expect(()=>serializeOwnerNavigation({page:'settings',group:'approvals',item:'pending-changes',packageFilter:'updates'})).toThrow();});
 it('refuses mismatching journey target, same-chain destination and cross-Safe return',()=>{
   expect(()=>serializeOwnerNavigation({...addChain,scope:source})).toThrow();
   expect(()=>serializeOwnerNavigation({...addChain,journey:{kind:'add-chain',source:destination,destination:{chain:'mainnet',chainId:1,scope:destination},returnTo:'manage_networks'}})).toThrow();
   expect(()=>serializeOwnerNavigation({...packageReturn,returnTo:{page:'settings',scope:destination}})).toThrow();
 });
 it('retains recovery on back/reload instead of falling back to the previous Safe',()=>{const state=reduceOwnerNavigation({revision:1,current:parsed(packageReturn)},{type:'popstate',search:'?nav_v=1&nav_page=manage&nav_safe=missing'});expect(state.current.kind).toBe('recovery');});
 it('legacy setup chain needs explicit current network resolution and never selects Safe',()=>{
   expect(codes(parseOwnerNavigation('?chain=base&token=PRIVATE'))).toContain('legacy_network_resolution_required');
   expect(parseLegacySetupChain('?chain=base',snapshot.networks!)).toEqual({kind:'route',route:{page:'setup',journey:{kind:'setup',destination:{chain:'base',chainId:8453}}}});
   expect(codes(parseLegacySetupChain('?chain=unknown',snapshot.networks!))).toContain('unknown_network');
   expect(codes(parseLegacySetupChain('?chain=base&tab=manage',snapshot.networks!))).toContain('ambiguous_legacy_chain');
 });
});
describe('fresh read resolution never silently switches Safe or infers authorization',()=>{
 it('accepts exact identity and derives package details only from current catalog',()=>{expect(resolveOwnerNavigation(packageReturn,snapshot)).toEqual({kind:'resolved',route:packageReturn,package:snapshot.catalog![0]});});
 it.each([
  ['missing Safe',{...snapshot,safes:[]},'unknown_safe'],
  ['unavailable Safes',{...snapshot,safes:undefined},'unavailable_safes'],
  ['duplicate machine',{...snapshot,safes:[snapshot.safes![0],snapshot.safes![0]]},'ambiguous_safe'],
  ['changed address',{...snapshot,safes:[{...snapshot.safes![0],safe:destination.address}]},'stale_safe'],
  ['changed chain',{...snapshot,safes:[{...snapshot.safes![0],chain:'mainnet'}]},'stale_safe'],
  ['unknown chain',{...snapshot,networks:[]},'unknown_network'],
  ['changed chain ID',{...snapshot,networks:[{chain:'base',chain_id:1}]},'stale_network'],
  ['unavailable catalog',{...snapshot,catalog:undefined},'unavailable_catalog'],
  ['missing package',{...snapshot,catalog:[]},'unknown_package'],
  ['duplicate package',{...snapshot,catalog:[snapshot.catalog![0],snapshot.catalog![0]]},'ambiguous_package'],
 ] as const)('recovers %s',(_label,data,code)=>{const result=resolveOwnerNavigation(packageReturn,data);expect(codes(result)).toContain(code);if(result.kind==='recovery')expect(result.route.scope).toEqual(source);});
 it('does not rebind same address to a different configured machine',()=>{expect(codes(resolveOwnerNavigation(packageReturn,{...snapshot,safes:[{name:'renamed',chain:'base',safe:source.address}]}))).toContain('unknown_safe');});
 it('requires selection for any existing destination Safe, including a unique one',()=>{
  const route:OwnerRoute={page:'setup',journey:{kind:'add-chain',source,destination:{chain:'mainnet',chainId:1},returnTo:'manage_networks'}};
  expect(codes(resolveOwnerNavigation(route,snapshot))).toContain('destination_selection_required');
  expect(resolveOwnerNavigation(route,{...snapshot,safes:[snapshot.safes![0]]}).kind).toBe('resolved');
 });
 it('withholds review resolution on stale scope and catches failed review reads',()=>{
  const resolveReview=vi.fn(()=> 'matched' as const);
  expect(resolveOwnerNavigation(addChain,{...snapshot,resolveReview}).kind).toBe('resolved');
  expect(resolveReview).toHaveBeenCalledWith(addChain.review,destination);resolveReview.mockClear();
  expect(codes(resolveOwnerNavigation(addChain,{...snapshot,safes:[],resolveReview}))).toContain('unknown_safe');expect(resolveReview).not.toHaveBeenCalled();
  expect(codes(resolveOwnerNavigation(addChain,{...snapshot,resolveReview:()=>{throw new Error('RPC unavailable');}}))).toContain('review_unavailable');
 });
 it.each(['missing','mismatch','unavailable'] as const)('keeps review %s in recovery',result=>{expect(codes(resolveOwnerNavigation(addChain,{...snapshot,resolveReview:()=>result}))).toContain('review_'+result);});
});

it('initial network routes ignore undeployed placeholders but retain real destination selection',()=>{
 const route:OwnerRoute={page:'setup',journey:{kind:'initial',destination:{chain:'base',chainId:8453}}};
 const placeholder={name:'base-safe',chain:'base',safe:'0x'+'0'.repeat(40)};
 expect(resolveOwnerNavigation(route,{...snapshot,safes:[placeholder]}).kind).toBe('resolved');
 const second={name:'second',chain:'base',safe:'0x'+'4'.repeat(40)};
 expect(codes(resolveOwnerNavigation(route,{...snapshot,safes:[placeholder,snapshot.safes![0],second]}))).toContain('destination_selection_required');
 expect(codes(resolveOwnerNavigation(route,{...snapshot,safes:undefined}))).toContain('unavailable_safes');
});

// Reloading setup after the Safe was deployed picks the Safe the onboarding status names, never by count alone.
it('initial setup picks the Safe the onboarding status names, and only that one',()=>{
 const route:OwnerRoute={page:'setup',journey:{kind:'initial',destination:{chain:'base',chainId:8453}}};
 const placeholder={name:'base-safe',chain:'base',safe:'0x'+'0'.repeat(40)};
 const deployed={name:'base-safe',chain:'base',safe:'0x'+'4'.repeat(40)};
 const other=snapshot.safes!.find(s=>s.chain==='base')!;
 const picked=resolveOwnerNavigation(route,{...snapshot,safes:[deployed,other],setupMachine:'base-safe'});
 expect(picked.kind).toBe('resolved');
 const scope={safe:'base-safe',chain:'base',chainId:8453,address:deployed.safe};
 expect(picked.route.journey?.destination?.scope).toEqual(scope);
 expect(picked.route.scope).toEqual(scope);
 // The named Safe is still a placeholder: another real Safe is never taken for it.
 expect(codes(resolveOwnerNavigation(route,{...snapshot,safes:[placeholder,other],setupMachine:'base-safe'}))).toContain('destination_selection_required');
 // No named machine: ask, even with one real Safe.
 expect(codes(resolveOwnerNavigation(route,{...snapshot,safes:[placeholder,other]}))).toContain('destination_selection_required');
});

describe('X2: three pages, five Settings groups, and every rc.29 link still lands',()=>{
 const table:[string,string|null,string|null,string,string][]=[
  ['manage','packages',null,'packages','catalog'],['manage','subscriptions',null,'packages','subscription'],['manage','perps',null,'permissions','perp-markets'],
  ['manage','chains',null,'safe','owners-networks'],['manage','settings','safe','safe','owners-networks'],['manage','settings','networks','safe','endpoints'],
  ['manage','settings','recovery','safe','recovery'],['manage','settings','swappers','safe','feeds-swappers'],['manage','settings','feeds','safe','feeds-swappers'],
  ['manage','settings','safe-api-key','safe','api-key'],['manage','settings','risk','permissions','mandate'],['policy','risk',null,'permissions','mandate'],
  ['policy','permissions',null,'permissions','gas-top-ups'],['policy','erc20',null,'permissions','token-transfers'],['policy','watchdog',null,'protection','watchdog'],
  ['policy','onchain',null,'protection','on-chain-limits'],['policy','feeds',null,'safe','feeds-swappers'],['policy','pending',null,'approvals','mandate-proposals'],
  ['policy','changes',null,'approvals','pending-changes'],['manage',null,null,'packages','catalog'],['policy',null,null,'approvals','pending-changes'],
 ];
 it.each(table)('old %s / %s / %s parses to settings / %s / %s',(page,section,settings,group,item)=>{
  const q=new URLSearchParams({nav_v:'1',nav_page:page});if(section)q.set('nav_section',section);if(settings)q.set('nav_settings',settings);
  expect(parseOwnerNavigation('?'+q.toString())).toEqual({kind:'route',route:{page:'settings',group,item}});
  expect(legacySettingsTarget(page,section,settings)).toEqual({group,item});
 });
 it('serialize → parse round-trips every new settings route, scoped and unscoped',()=>{
  for(const g of SETTINGS_GROUPS)for(const i of g.items){
   for(const route of [{page:'settings',group:g.id,item:i.id},{page:'settings',group:g.id,item:i.id,scope:source}] as OwnerRoute[])expect(parsed(route)).toEqual({kind:'route',route});
  }
  expect(parsed({page:'settings',group:'safe'})).toEqual({kind:'route',route:{page:'settings',group:'safe',item:'owners-networks'}});
 });
 it('nav_v=1 links with unknown sections, groups or items fall to recovery, never to a wrong page',()=>{
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=manage&nav_section=bogus'))).toContain('invalid_section');
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=manage&nav_section=settings&nav_settings=bogus'))).toContain('invalid_settings');
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=settings&nav_group=bogus'))).toContain('invalid_group');
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=settings&nav_group=safe&nav_item=catalog'))).toContain('invalid_item');
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=settings&nav_item=catalog'))).toContain('invalid_item');
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=policy&nav_section=changes&nav_settings=safe'))).toContain('invalid_settings');
 });
 it('legacy ?tab= and ?manage_view= entries land in Settings',()=>{
  expect(parseOwnerNavigation('?tab=manage')).toEqual({kind:'route',route:{page:'settings',group:'packages',item:'catalog'}});
  expect(parseOwnerNavigation('?tab=console&manage_view=chains')).toEqual({kind:'route',route:{page:'settings',group:'safe',item:'owners-networks'}});
  expect(parseOwnerNavigation('?tab=policy')).toEqual({kind:'route',route:{page:'settings',group:'approvals',item:'pending-changes'}});
  expect(parseOwnerNavigation('?tab=approvals')).toEqual({kind:'route',route:{page:'approvals'}});
 });
 it('return targets saved under the old shape are re-mapped on read, new ones pass through',()=>{
  expect(canonicalLocation({page:'policy',section:'changes',scope:source})).toEqual({page:'settings',group:'approvals',item:'pending-changes',scope:source});
  expect(canonicalLocation({page:'manage',section:'settings',settings:'recovery'})).toEqual({page:'settings',group:'safe',item:'recovery'});
  expect(canonicalLocation({page:'manage',section:'packages',packageFilter:'paid',scope:source})).toEqual({page:'settings',group:'packages',item:'catalog',packageFilter:'paid',scope:source});
  const fresh:OwnerRoute={page:'settings',group:'permissions',item:'mandate',scope:source};
  expect(canonicalLocation(fresh)).toBe(fresh);
  const stored={page:'settings',group:'approvals',item:'pending-changes',scope:source,review:{kind:'checkout',id:'review-1'},returnTo:{page:'manage',section:'subscriptions',scope:source}} as unknown as OwnerRoute;
  expect(canonicalRoute(stored).returnTo).toEqual({page:'settings',group:'packages',item:'subscription',scope:source});
  const navigated=reduceOwnerNavigation({revision:0,current:{kind:'entry'}},{type:'navigate',route:{page:'policy',section:'onchain',scope:source} as unknown as OwnerRoute});
  expect(navigated.current).toEqual({kind:'route',route:{page:'settings',group:'protection',item:'on-chain-limits',scope:source}});
 });
});

describe('a route to one limit (#336)',()=>{
 it('opens Rules on a known limit and round-trips',()=>{
  expect(parseOwnerNavigation('?nav_v=1&nav_page=rules&nav_rule=caps.per_tx')).toEqual({kind:'route',route:{page:'rules',rule:'caps.per_tx'}});
  expect(parseOwnerNavigation('?nav_v=1&nav_page=rules&nav_rule=perp-markets')).toEqual({kind:'route',route:{page:'rules',rule:'perp-markets'}});
  expect(parsed({page:'rules',rule:'cadence.max_actions_per_day'})).toEqual({kind:'route',route:{page:'rules',rule:'cadence.max_actions_per_day'}});
 });
 it('refuses an unknown limit or a limit on another page',()=>{
  const codes=(r:ReturnType<typeof parseOwnerNavigation>)=>r.kind==='recovery'?r.issues.map(i=>i.code):[];
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=rules&nav_rule=staleness.l1'))).toContain('invalid_rule');
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=rules&nav_rule=%3Cscript%3E'))).toContain('invalid_rule');
  expect(codes(parseOwnerNavigation('?nav_v=1&nav_page=home&nav_rule=caps.per_tx'))).toContain('invalid_rule');
 });
});
