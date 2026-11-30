import {describe,expect,it} from 'vitest';
import {SETTINGS_GROUPS,parseOwnerNavigation,serializeOwnerNavigation,canonicalRoute,type OwnerRoute,type SettingsItem} from './ownerNavigation';
import {SIDEBAR_ITEMS,areaOfItem,areaOfRoute,groupsForArea,sidebarItemOf,sidebarRoute,areaDefaultItem,scopedRoute} from './sidebarModel';

const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const allItems=SETTINGS_GROUPS.flatMap(g=>g.items.map(i=>i.id));

describe('0.1.5 sidebar',()=>{
 it('lists the seven items in the owner’s order',()=>{
  expect(SIDEBAR_ITEMS.map(i=>i.label)).toEqual(['Overview','Activity','Portfolio','Packages','Rules','Billing','Settings']);
  expect(SIDEBAR_ITEMS.map(i=>i.id)).toEqual(['home','activity','portfolio','packages','rules','billing','settings']);
 });
 it('puts every existing Settings item in exactly one area, as the spec maps them',()=>{
  for(const item of allItems)expect(['rules','billing','settings']).toContain(areaOfItem(item));
  const by=(area:string)=>allItems.filter(i=>areaOfItem(i)===area);
  expect(by('billing')).toEqual(['subscription']);
  expect(by('rules')).toEqual(expect.arrayContaining<SettingsItem>(['mandate','gas-top-ups','token-transfers','perp-markets','pending-changes','mandate-proposals','catalog','package-access']));
  expect(by('settings')).toEqual(expect.arrayContaining<SettingsItem>(['watchdog','on-chain-limits','owners-networks','endpoints','recovery','orbit-version']));
  const shown=(['rules','billing','settings'] as const).flatMap(a=>groupsForArea(a).flatMap(g=>g.items.map(i=>i.id)));
  expect([...shown].sort()).toEqual([...allItems].sort());
 });
 it('every sidebar item is a valid route that comes back as the same item',()=>{
  for(const {id} of SIDEBAR_ITEMS){
   const route=sidebarRoute(id,scope),parsed=parseOwnerNavigation(serializeOwnerNavigation(route));
   expect(parsed.kind).toBe('route');
   expect(sidebarItemOf((parsed as {route:OwnerRoute}).route)).toBe(id);
  }
 });
 it('keeps the Safe chosen in the top bar on every page, and none means all Safes',()=>{
  for(const {id} of SIDEBAR_ITEMS){expect(sidebarRoute(id,scope).scope).toEqual(scope);expect(sidebarRoute(id).scope).toBeUndefined();}
 });
 it('switching Safe keeps the page and its own location, and drops what belonged to the old Safe',()=>{
  const other={...scope,safe:'eth-safe',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
  expect(scopedRoute({page:'packages'},other)).toEqual({page:'packages',scope:other});
  expect(scopedRoute({page:'activity',section:'subscription_payments',scope},undefined)).toEqual({page:'activity',section:'subscription_payments'});
  const catalog:OwnerRoute={page:'settings',group:'packages',item:'catalog',scope,packageFilter:'paid',packageQuery:'gas',packageId:'x/y',returnTo:{page:'rules',scope}};
  const moved=scopedRoute(catalog,other);
  expect(moved).toEqual({page:'settings',group:'packages',item:'catalog',packageFilter:'paid',packageQuery:'gas',scope:other});
  expect(parseOwnerNavigation(serializeOwnerNavigation(moved)).kind).toBe('route');
  const review:OwnerRoute={page:'approvals',scope,review:{kind:'proposal',id:'mp_1'}};
  expect(scopedRoute(review)).toEqual({page:'approvals'});
 });
 it('Packages is its own page',()=>{
  expect(sidebarItemOf({page:'packages'})).toBe('packages');
  expect(sidebarRoute('packages',scope)).toEqual({page:'packages',scope});
 });
 it('lands old manage and policy links under their new area',()=>{
  const old=(page:string,section:string)=>canonicalRoute({page,section} as unknown as OwnerRoute);
  expect(sidebarItemOf(old('manage','subscriptions'))).toBe('billing');
  expect(sidebarItemOf(old('policy','risk'))).toBe('rules');
  expect(sidebarItemOf(old('policy','changes'))).toBe('rules');
  expect(sidebarItemOf(old('policy','watchdog'))).toBe('settings');
  expect(sidebarItemOf(old('manage','chains'))).toBe('settings');
 });
 it('setup belongs to Home and the old approvals page to Rules',()=>{
  expect(sidebarItemOf({page:'setup'})).toBe('home');
  expect(sidebarItemOf({page:'approvals'})).toBe('rules');
  expect(sidebarItemOf({page:'settings'})).toBe('settings');
  expect(areaOfRoute({page:'settings',group:'packages'})).toBe('rules');
 });
 it('opens an area’s group on that area’s first item',()=>{
  expect(areaDefaultItem('rules','packages')).toBe('catalog');
  expect(areaDefaultItem('billing','packages')).toBe('subscription');
  expect(areaDefaultItem('settings','packages')).toBeUndefined();
 });
});
