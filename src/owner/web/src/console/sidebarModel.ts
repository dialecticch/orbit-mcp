// The sidebar: seven items in the owner's order: Overview (the 'home' page), Activity, Portfolio, Packages, Rules, Billing,
// Settings. Old links to the Agent page land on Overview. Rules, Billing and Settings are also AREAS over the existing Settings
// routes, so every saved link, return target and old manage/policy link keeps landing where it did, under its new name.
import {SETTINGS_GROUPS,type OwnerRoute,type SafeScope,type SettingsGroup,type SettingsItem} from './ownerNavigation';

export type SidebarItem='home'|'activity'|'portfolio'|'packages'|'rules'|'billing'|'settings';
export type SettingsArea='rules'|'billing'|'settings';
/** The sidebar, top to bottom. Labels are the owner's words. */
export const SIDEBAR_ITEMS:readonly {id:SidebarItem;label:string}[]=[
 {id:'home',label:'Overview'},
 {id:'activity',label:'Activity'},
 {id:'portfolio',label:'Portfolio'},
 {id:'packages',label:'Packages'},
 {id:'rules',label:'Rules'},
 {id:'billing',label:'Billing'},
 {id:'settings',label:'Settings'},
];
export const AREA_LABELS:Record<SettingsArea,string>={rules:'Rules',billing:'Billing',settings:'Settings'};
/** What each area is for, one line, shown under its title. */
export const AREA_LEDES:Record<SettingsArea,string>={
 rules:'What your agent may do. Changes are drafted here and signed once.',
 billing:'Your plan and its payments.',
 settings:'Connections, protection, your approval keys and recovery.',
};
/** Which area each existing Settings item now lives under (spec section 3). */
const ITEM_AREAS:Record<SettingsItem,SettingsArea>={
 'catalog':'rules','package-access':'rules','mandate':'rules','gas-top-ups':'rules','token-transfers':'rules','perp-markets':'rules',
 'pending-changes':'rules','mandate-proposals':'rules',
 'subscription':'billing',
 'watchdog':'settings','on-chain-limits':'settings','owners-networks':'settings','add-network':'settings','endpoints':'settings','hyperliquid':'settings',
 'recovery':'settings','feeds-swappers':'settings','api-key':'settings','kit-configuration':'settings','orbit-version':'settings',
};
export function areaOfItem(item:SettingsItem):SettingsArea {return ITEM_AREAS[item];}
/** Perp markets are Hyperliquid's, on HyperEVM. Whether any added network has them. */
export function networksHavePerps(scopes:readonly {chainId:number}[]):boolean {return scopes.some(s=>s.chainId===999);}
/** The Settings groups an area shows, each with only that area's items; empty groups are dropped.
 * `perps: false` (no added network has perps) leaves out Perp markets and Hyperliquid. */
export function groupsForArea(area:SettingsArea,options:{perps?:boolean}={}):readonly {id:SettingsGroup;label:string;sub:string;items:readonly {id:SettingsItem;label:string}[]}[] {
 const shown=(id:SettingsItem)=>ITEM_AREAS[id]===area&&!(options.perps===false&&(id==='perp-markets'||id==='hyperliquid'));
 return SETTINGS_GROUPS.map(g=>({...g,items:g.items.filter(i=>shown(i.id))})).filter(g=>g.items.length>0);
}
/** The first item an area opens on when a group is chosen without an item. */
export function areaDefaultItem(area:SettingsArea,group:SettingsGroup):SettingsItem|undefined {
 return groupsForArea(area).find(g=>g.id===group)?.items[0]?.id;
}
/** The area a Settings route belongs to. A bare Settings route is the Settings area. */
export function areaOfRoute(route:Pick<OwnerRoute,'page'|'group'|'item'>):SettingsArea {
 if(route.item)return areaOfItem(route.item);
 if(route.group){const first=SETTINGS_GROUPS.find(g=>g.id===route.group)?.items[0];if(first)return areaOfItem(first.id);}
 return 'settings';
}
/** Which sidebar item is current for a route. Setup belongs to Home (the
 * checklist lives there); the old approvals page belongs to Rules. */
export function sidebarItemOf(route:Pick<OwnerRoute,'page'|'group'|'item'>):SidebarItem {
 switch(route.page){
  case 'home':case 'setup':return 'home';
  case 'packages':return 'packages';
  case 'rules':return 'rules';
  case 'billing':return 'billing';
  case 'portfolio':return 'portfolio';
  case 'activity':return 'activity';
  case 'approvals':return 'rules';
  // The tray is reached from Overview's Needs you and the top bar.
  case 'changes':return 'home';
  // The old catalog is what the Packages page shows.
  case 'settings':return route.item==='catalog'?'packages':areaOfRoute(route);
 }
}
/** Where a sidebar item goes. The Safe chosen in the top bar stays
 * chosen on every page; no Safe means all of them. */
export function sidebarRoute(item:SidebarItem,scope?:SafeScope):OwnerRoute {
 return {page:item,...(scope?{scope}:{})};
}
/** The current page shown for one Safe, or for all of them (no scope). Only
 * the page's own location is kept: a return target, review, package or setup
 * journey belongs to the Safe it was opened for, so switching drops it. */
export function scopedRoute(route:OwnerRoute,scope?:SafeScope):OwnerRoute {
 return {page:route.page,
  ...((route.page==='activity'||route.page==='billing'||route.page==='rules')&&route.section?{section:route.section}:{}),
  // A package's page is the same for every Safe.
  ...(route.page==='packages'&&route.packageId?{packageId:route.packageId}:{}),
  ...(route.page==='settings'&&route.group?{group:route.group,...(route.item?{item:route.item}:{})}:{}),
  ...(route.packageFilter?{packageFilter:route.packageFilter}:{}),...(route.packageQuery!==undefined?{packageQuery:route.packageQuery}:{}),
  ...(scope?{scope}:{})};
}
