/** Navigation intent only. No URL, parse result or resolved route authorizes an action. */
// Rules and Billing are pages of their own; their detail items stay Settings routes (sidebarModel.ts). Old Manage/Policy
// sections live in Settings groups. Old links to the Agent page (nav_page=agent, ?tab=agent) open Overview, the 'home' page.
export type OwnerSection = 'home' | 'activity' | 'portfolio' | 'packages' | 'rules' | 'billing' | 'settings';
/** Every page of the new frame (sidebar), in sidebar order. App renders each one in the shell. */
export const OWNER_SECTIONS: readonly OwnerSection[] = ['home', 'activity', 'portfolio', 'packages', 'rules', 'billing', 'settings'];
// Keep the existing caller compatible; canonical callers use parseOwnerNavigation.
export function initialOwnerSection(requested: string | null): OwnerSection {
  return requested === 'manage' || requested === 'console' || requested === 'policy' || requested === 'settings' ? 'settings'
    : requested === 'activity' ? 'activity' : requested === 'portfolio' ? 'portfolio' : requested === 'packages' ? 'packages'
    : requested === 'rules' ? 'rules' : requested === 'billing' ? 'billing' : 'home';
}
/** 'changes' is the Changes-to-approve tray, for every Safe at once (linked from the top bar and Needs you, not the sidebar). */
export type Page = OwnerSection | 'setup' | 'approvals' | 'changes';
export type ActivityTab = 'actions' | 'operations' | 'subscription_payments' | 'safe_events' | 'mandate_events';
export type SetupView = 'network' | 'progress' | 'review' | 'approval' | 'funding' | 'protection' | 'complete';
/** Billing's one sub-page, Change plan. */
export type BillingView = 'plans';
/** Rules' second tab, On-chain limits (Agent rules is the page itself). */
export type RulesTab = 'onchain';
export type SettingsGroup = 'packages' | 'permissions' | 'protection' | 'approvals' | 'safe';
export type SettingsItem = 'catalog' | 'subscription' | 'package-access' | 'mandate' | 'gas-top-ups' | 'token-transfers' | 'perp-markets'
  | 'watchdog' | 'on-chain-limits' | 'pending-changes' | 'mandate-proposals' | 'owners-networks' | 'add-network' | 'endpoints' | 'recovery' | 'feeds-swappers' | 'api-key' | 'kit-configuration' | 'orbit-version';
/** The five Settings groups in page order, with their items in order; the first item of a group is its default. */
export const SETTINGS_GROUPS: readonly { id: SettingsGroup; label: string; sub: string; items: readonly { id: SettingsItem; label: string }[] }[] = [
  { id: 'packages', label: 'Packages', sub: 'What your agent can run', items: [{ id: 'catalog', label: 'Catalog and installed' }, { id: 'subscription', label: 'Subscription' }, { id: 'package-access', label: 'Package access' }] },
  { id: 'permissions', label: 'Permissions', sub: 'Limits you have signed', items: [{ id: 'mandate', label: 'Agent mandate' }, { id: 'gas-top-ups', label: 'Fee top-ups' }, { id: 'token-transfers', label: 'Token transfers' }, { id: 'perp-markets', label: 'Perp markets' }] },
  { id: 'protection', label: 'Protection', sub: 'Watching the wallet for you', items: [{ id: 'watchdog', label: 'Watchdog' }, { id: 'on-chain-limits', label: 'On-chain safety limits' }] },
  { id: 'approvals', label: 'Approvals', sub: 'Waiting for you', items: [{ id: 'pending-changes', label: 'Pending changes' }, { id: 'mandate-proposals', label: 'Mandate proposals' }] },
  { id: 'safe', label: 'Wallet', sub: 'Approval keys, networks, Safe API key', items: [{ id: 'owners-networks', label: 'Approval keys and networks' }, { id: 'add-network', label: 'Add a network' }, { id: 'endpoints', label: 'Connection endpoints' }, { id: 'recovery', label: 'Recovery backup' }, { id: 'feeds-swappers', label: 'Price feeds and swappers' }, { id: 'api-key', label: 'Safe API key' }, { id: 'kit-configuration', label: 'Orbit configuration' }, { id: 'orbit-version', label: 'Orbit version' }] },
];
export function settingsGroupOf(item: SettingsItem): SettingsGroup { return SETTINGS_GROUPS.find(g => g.items.some(i => i.id === item))!.id; }
export function defaultSettingsItem(group: SettingsGroup): SettingsItem { return SETTINGS_GROUPS.find(g => g.id === group)!.items[0].id; }
/** The old page/section/settings shapes (older links, stored return targets) and where they live now. */
const LEGACY_ROUTES: Record<string, { group: SettingsGroup; item: SettingsItem }> = {
  'manage/packages': { group: 'packages', item: 'catalog' }, 'manage/subscriptions': { group: 'packages', item: 'subscription' }, 'manage/perps': { group: 'permissions', item: 'perp-markets' },
  'manage/chains': { group: 'safe', item: 'owners-networks' }, 'manage/settings': { group: 'safe', item: 'owners-networks' }, 'manage/settings/safe': { group: 'safe', item: 'owners-networks' },
  'manage/settings/networks': { group: 'safe', item: 'endpoints' }, 'manage/settings/recovery': { group: 'safe', item: 'recovery' }, 'manage/settings/swappers': { group: 'safe', item: 'feeds-swappers' },
  'manage/settings/feeds': { group: 'safe', item: 'feeds-swappers' }, 'manage/settings/safe-api-key': { group: 'safe', item: 'api-key' }, 'manage/settings/risk': { group: 'permissions', item: 'mandate' },
  'policy/risk': { group: 'permissions', item: 'mandate' }, 'policy/permissions': { group: 'permissions', item: 'gas-top-ups' }, 'policy/erc20': { group: 'permissions', item: 'token-transfers' },
  'policy/watchdog': { group: 'protection', item: 'watchdog' }, 'policy/onchain': { group: 'protection', item: 'on-chain-limits' }, 'policy/feeds': { group: 'safe', item: 'feeds-swappers' },
  'policy/pending': { group: 'approvals', item: 'mandate-proposals' }, 'policy/changes': { group: 'approvals', item: 'pending-changes' },
  'manage': { group: 'packages', item: 'catalog' }, 'policy': { group: 'approvals', item: 'pending-changes' },
};
/** Map an old manage/policy location to its Settings group and item; null when the old pair is unknown. */
export function legacySettingsTarget(page: string, section: string | null, settings: string | null): { group: SettingsGroup; item: SettingsItem } | null {
  if (page !== 'manage' && page !== 'policy') return null;
  const key = [page, section, section === 'settings' ? settings : null].filter(v => v !== null).join('/');
  return LEGACY_ROUTES[key] ?? null;
}
/** The limits a refusal can name (the server's `RULE_PLACES` keys, kept equal by a test): an agent rule's key, or the Perp markets row. */
export const RULE_ROUTE_KEYS = ['caps.per_tx','caps.daily_deployment','caps.per_token','caps.per_target','caps.per_target_daily','caps.max_perp_leverage',
  'caps.max_group_leverage','caps.max_position_concentration_pct','caps.max_protocol_concentration_pct','caps.exit_capacity_pct','scope.allow_debt_positions',
  'scope.denied_position_ids','cadence.max_actions_per_hour','cadence.max_actions_per_day','perp-markets'] as const;
export type RuleRouteKey = typeof RULE_ROUTE_KEYS[number];
export interface SafeScope { safe: string; chain: string; chainId: number; address: string;
  /** Connected, and Orbit can't confirm it is the user's: no address to copy, no request for money. */ notConfirmed?: true;
  /** Connected, and Orbit read that it has no Orbit module: nothing of it is watched or waiting to be finished. */ notSetUp?: true }
export interface Destination { chain: string; chainId: number; scope?: SafeScope }
export interface LocationIntent {
  page: Page;
  /** `browse` opens Packages on Browse (the plan confirmation's "Add included packages"). */
  section?: ActivityTab | SetupView | BillingView | RulesTab | 'browse';
  group?: SettingsGroup;
  item?: SettingsItem;
  scope?: SafeScope;
  packageFilter?: 'all' | 'installed' | 'updates' | 'paid';
  packageQuery?: string;
  /** Rules opens with this limit's row open (a refusal named it). Only a key in RULE_ROUTE_KEYS. */
  rule?: RuleRouteKey;
}
export type ReviewReference = { kind: 'batch'; safeTxHash: string } | { kind: 'proposal' | 'checkout'; id: string };
export interface OwnerRoute extends LocationIntent {
  journey?: { kind: 'initial' | 'setup'; destination?: Destination } | {
    kind: 'add-chain'; source: SafeScope; destination?: Destination;
    returnTo: 'manage_networks' | 'onboarding_completion';
  };
  // Only identity is retained. Resolve name, curator, tier and version from current catalog.
  packageId?: string;
  /** The plan Change plan (or the payment screen it hands to) opens with. Never a purchase by itself. */
  planPick?: 'basic' | 'pro';
  review?: ReviewReference;
  returnTo?: LocationIntent;
}
export interface NavigationIssue { code: string; field: string }
export type ParseResult = { kind: 'entry' } | { kind: 'route'; route: OwnerRoute } | {
  kind: 'recovery'; issues: NavigationIssue[];
};
const sections: Record<Page, readonly string[]> = {
  home: [], portfolio: [], packages: ['browse'], rules: ['onchain'], billing: ['plans'], activity: ['actions','operations','subscription_payments','safe_events','mandate_events'],
  settings: [], changes: [], setup: ['network','progress','review','approval','funding','protection','complete'], approvals: [],
};
const legacyPages = ['manage','policy'];
const legacySections: Record<string, readonly string[]> = { manage: ['packages','perps','subscriptions','chains','settings'], policy: ['risk','pending','changes','watchdog','onchain','feeds','permissions','erc20'] };
const filters = ['all','installed','updates','paid'];
const scopeKeys = ['safe','chain','chain_id','address'];
const locationKeys = ['page','section','settings','group','item','filter','query','rule',...scopeKeys];
const keys = new Set(['v',...locationKeys,'package','plan','review_kind','review_id','flow','return',
  ...scopeKeys.map(k=>'source_'+k),'destination_chain','destination_chain_id','destination_safe','destination_address',
  ...locationKeys.map(k=>'back_'+k)]);
const textId = (s: string) => s.length > 0 && s.length <= 160 && !/[\u0000-\u001f\u007f\ufffd]/.test(s) && s === s.trim();
const chainKey = (s: string) => /^[a-z][a-z0-9_-]{0,63}$/.test(s);
const address = (s: string) => /^0x[0-9a-f]{40}$/i.test(s) && !/^0x0{40}$/i.test(s);
const digest = (s: string) => /^0x[0-9a-f]{64}$/i.test(s);
const numberId = (s: string) => /^[1-9][0-9]*$/.test(s) && Number.isSafeInteger(Number(s));
const packageId = (s: string) => /^[a-zA-Z0-9][a-zA-Z0-9._/-]{0,159}$/.test(s);
const opaqueId = (s: string) => /^[a-zA-Z0-9][a-zA-Z0-9._:-]{0,159}$/.test(s);

/** Accept a location.search string, never a full URL. Auth/unrelated host keys are ignored, not retained. */
export function parseOwnerNavigation(search: string): ParseResult {
  const query = new URLSearchParams(search);
  const issues: NavigationIssue[] = [];
  const fail = (code: string, field: string) => { issues.push({code,field}); };
  const read = (key: string) => query.get('nav_'+key);
  const canonical = [...query.keys()].some(k=>k.startsWith('nav_'));
  // Preview/unsupported legacy scope hints must never be mistaken for an unscoped entry.
  for (const key of ['safe','safe_address','chain_id','source','destination','flow','screen','phase']) {
    if(query.has(key)) fail('unsupported_legacy_scope',key);
  }
  for (const key of new Set(query.keys())) {
    if (key.startsWith('nav_') && !keys.has(key.slice(4))) fail('unknown_field',key);
    if ((key.startsWith('nav_') || ['tab','chain','manage_view'].includes(key)) && query.getAll(key).length !== 1) fail('ambiguous',key);
  }
  if (!canonical) {
    const tab = query.get('tab'), chain = query.get('chain'), view = query.get('manage_view');
    if (!tab && !chain && !view && !issues.length) return {kind:'entry'};
    const aliases: Record<string,string> = {console:'manage',wizard:'setup',ceremonies:'approvals',approvals:'approvals',setup:'setup',home:'home',agent:'home',packages:'packages',portfolio:'portfolio',activity:'activity',manage:'manage',policy:'policy',settings:'settings',changes:'changes'};
    const page = tab ? (Object.prototype.hasOwnProperty.call(aliases,tab) ? aliases[tab] : undefined) : chain ? 'setup' : undefined;
    if (!page) fail('unknown_page','tab');
    if (chain && (!chainKey(chain) || page !== 'setup')) fail('ambiguous_legacy_chain','chain');
    if (view && (page !== 'manage' || !legacySections.manage.includes(view))) fail('invalid_section','manage_view');
    if (issues.length) return {kind:'recovery',issues};
    // Legacy chain has no chain ID. Preserve it for an explicit network-only lookup,
    // without guessing an ID or Safe. Caller uses parseLegacySetupChain below.
    if (chain) return {kind:'recovery',issues:[{code:'legacy_network_resolution_required',field:'chain'}]};
    const target = legacySettingsTarget(page!, view, null);
    return {kind:'route',route: target ? {page:'settings',group:target.group,item:target.item} : {page:page as Page}};
  }
  if (read('v') !== '1') fail('unsupported_version','nav_v');
  if (['tab','chain','manage_view'].some(k=>query.has(k))) fail('mixed_legacy_route','navigation');
  const scope = (prefix: string): SafeScope | undefined => {
    const values = scopeKeys.map(k=>read(prefix+k));
    if (values.every(v=>v===null)) return undefined;
    if (values.some(v=>v===null)) { fail('incomplete_scope',prefix+'scope'); return undefined; }
    const [safe,chain,chainId,addr] = values as string[];
    if (!textId(safe) || !chainKey(chain) || !numberId(chainId) || !address(addr)) {
      fail('invalid_scope',prefix+'scope'); return undefined;
    }
    return {safe,chain,chainId:Number(chainId),address:addr.toLowerCase()};
  };
  const location = (prefix: string): LocationIntent => {
    const rawPage = read(prefix+'page') ?? '';
    // An old link to the Agent page opens Overview.
    let page = (rawPage === 'agent' ? 'home' : rawPage) as Page;
    let section = read(prefix+'section'), group = read(prefix+'group'), item = read(prefix+'item');
    const setting = read(prefix+'settings'), filter = read(prefix+'filter'), searchText = read(prefix+'query'), rule = read(prefix+'rule');
    if (legacyPages.includes(rawPage)) {
      // An older link: manage/policy with their sections (and the old settings sub-section) map to a Settings group and item.
      if (section !== null && !legacySections[rawPage].includes(section)) fail('invalid_section',prefix+'section');
      else if (setting !== null && (rawPage !== 'manage' || section !== 'settings')) fail('invalid_settings',prefix+'settings');
      else {
        const target = legacySettingsTarget(rawPage, section, setting);
        if (!target) fail('invalid_settings',prefix+'settings');
        else { page = 'settings'; group = target.group; item = target.item; section = null; }
      }
    } else {
      if (!Object.prototype.hasOwnProperty.call(sections,page)) fail('unknown_page',prefix+'page');
      if (setting !== null) fail('invalid_settings',prefix+'settings');
      if (section !== null && (!Object.prototype.hasOwnProperty.call(sections,page) || !sections[page].includes(section))) fail('invalid_section',prefix+'section');
    }
    if (page === 'settings') {
      const knownGroup = SETTINGS_GROUPS.find(g => g.id === group);
      if (group !== null && !knownGroup) fail('invalid_group',prefix+'group');
      if (item !== null && (!knownGroup || !knownGroup.items.some(i => i.id === item))) fail('invalid_item',prefix+'item');
      if (group === null && item !== null) fail('invalid_item',prefix+'item');
      if (knownGroup && item === null) item = knownGroup.items[0].id;
    } else if (group !== null || item !== null) fail('invalid_group',prefix+'group');
    const onCatalog = page === 'settings' && group === 'packages' && item === 'catalog';
    if (filter !== null && (!onCatalog || !filters.includes(filter))) fail('invalid_filter',prefix+'filter');
    if (searchText !== null && (!onCatalog || searchText.length>160 || /[\u0000-\u001f\u007f\ufffd]/.test(searchText))) fail('invalid_query',prefix+'query');
    if (rule !== null && (page !== 'rules' || !(RULE_ROUTE_KEYS as readonly string[]).includes(rule))) fail('invalid_rule',prefix+'rule');
    const selected = scope(prefix);
    return {page,...(rule !== null ? {rule:rule as RuleRouteKey} : {}),...(section !== null ? {section:section as LocationIntent['section']} : {}),
      ...(group !== null ? {group:group as SettingsGroup} : {}),...(item !== null ? {item:item as SettingsItem} : {}),
      ...(filter !== null ? {packageFilter:filter as LocationIntent['packageFilter']} : {}),...(searchText !== null ? {packageQuery:searchText} : {}),...(selected ? {scope:selected} : {})};
  };
  const route: OwnerRoute = location('');
  if (locationKeys.some(k=>read('back_'+k)!==null)) route.returnTo=location('back_');
  const pkg = read('package');
  if (pkg !== null) {
    // The Packages page's detail is for every Safe, so it needs no scope.
    if (!packageId(pkg) || (route.page!=='packages' && !route.scope) || !(route.page==='packages' || route.page==='settings' && route.group==='packages' && ['catalog','subscription'].includes(route.item ?? '') || route.page==='approvals')) fail('invalid_package_intent','package');
    route.packageId=pkg;
  }
  const plan = read('plan');
  if (plan !== null) {
    // Change plan, or an older link to the retired payment screen (it opens Change plan with this plan).
    const onPlans = route.page==='billing' && route.section==='plans' || route.page==='settings' && route.item==='subscription';
    if (!(onPlans && (plan==='basic' || plan==='pro'))) fail('invalid_plan','plan');
    else route.planPick=plan;
  }
  const kind = read('review_kind'), id = read('review_id');
  if (kind !== null || id !== null) {
    if (!route.scope || !id || !(['batch','proposal','checkout'].includes(kind ?? '')) || (kind==='batch' ? !digest(id) : !opaqueId(id))) fail('invalid_review_reference','review');
    else route.review = kind==='batch' ? {kind,safeTxHash:id.toLowerCase()} : {kind:kind as 'proposal'|'checkout',id};
  }
  const flow=read('flow'), source=scope('source_');
  const dc=read('destination_chain'), di=read('destination_chain_id'), ds=read('destination_safe'), da=read('destination_address');
  let destination: Destination | undefined;
  if ([dc,di,ds,da].some(v=>v!==null)) {
    if (!dc || !di || !chainKey(dc) || !numberId(di) || (ds===null)!==(da===null) || (ds!==null && (!textId(ds)||!address(da!)))) fail('invalid_destination','destination');
    else destination = {chain:dc,chainId:Number(di),...(ds!==null ? {scope:{safe:ds,chain:dc,chainId:Number(di),address:da!.toLowerCase()}} : {})};
  }
  const journeyReturn = read('return');
  if (flow !== null) {
    if (route.page!=='setup' && route.page!=='approvals') fail('invalid_journey_page','flow');
    if ((flow==='initial' || flow==='setup') && !source && journeyReturn===null) route.journey={kind:flow,...(destination?{destination}:{})};
    else if (flow==='add-chain' && source && (journeyReturn==='manage_networks'||journeyReturn==='onboarding_completion')) {
      route.journey={kind:flow,source,...(destination?{destination}:{}),returnTo:journeyReturn};
      if (destination?.chainId===source.chainId) fail('same_chain_destination','destination');
    } else fail('invalid_journey','flow');
    if (route.scope && (!destination?.scope || !sameScope(route.scope,destination.scope))) fail('journey_scope_mismatch','scope');
  } else if (source || destination || journeyReturn!==null) fail('orphan_journey_fields','flow');
  if (route.returnTo && route.scope && !route.returnTo.scope) fail('missing_return_scope','back_scope');
  if (route.returnTo?.scope && route.scope && !sameScope(route.returnTo.scope,route.scope)) {
    const sourceReturn = route.journey?.kind==='add-chain' && sameScope(route.returnTo.scope,route.journey.source);
    if (!sourceReturn) fail('return_scope_mismatch','back_scope');
  }
  return issues.length ? {kind:'recovery',issues} : {kind:'route',route};
}
export function sameScope(a: SafeScope,b: SafeScope): boolean {
  return a.safe===b.safe && a.chain===b.chain && a.chainId===b.chainId && a.address.toLowerCase()===b.address.toLowerCase();
}
/** Explicitly resolve only the legacy network name; never choose a Safe or run setup. */
export function parseLegacySetupChain(search: string, networks: readonly NetworkIdentity[]): ParseResult {
  const parsed=parseOwnerNavigation(search);
  if (parsed.kind!=='recovery' || parsed.issues.length!==1 || parsed.issues[0].code!=='legacy_network_resolution_required') return parsed;
  const chain=new URLSearchParams(search).get('chain')!;
  const found=networks.filter(n=>n.chain===chain);
  if (found.length!==1) return {kind:'recovery',issues:[{code:found.length?'ambiguous_network':'unknown_network',field:'chain'}]};
  return {kind:'route',route:{page:'setup',journey:{kind:'setup',destination:{chain,chainId:found[0].chain_id}}}};
}

/** Produces navigation keys only. Do not replace location.search with this string: retain host authentication separately. */
export function serializeOwnerNavigation(route: OwnerRoute): string {
  const q=new URLSearchParams(); q.set('nav_v','1');
  const put=(key:string,value:string|number|undefined)=>{if(value!==undefined)q.set('nav_'+key,String(value));};
  const writeScope=(prefix:string,s:SafeScope)=>{put(prefix+'safe',s.safe);put(prefix+'chain',s.chain);put(prefix+'chain_id',s.chainId);put(prefix+'address',s.address.toLowerCase());};
  const writeLocation=(prefix:string,l:LocationIntent)=>{put(prefix+'page',l.page);put(prefix+'section',l.section);put(prefix+'group',l.group);put(prefix+'item',l.item);put(prefix+'filter',l.packageFilter);put(prefix+'query',l.packageQuery);put(prefix+'rule',l.rule);if(l.scope)writeScope(prefix,l.scope);};
  writeLocation('',route); if(route.returnTo)writeLocation('back_',route.returnTo);
  put('package',route.packageId);put('plan',route.planPick);
  if(route.review){put('review_kind',route.review.kind);put('review_id',route.review.kind==='batch'?route.review.safeTxHash.toLowerCase():route.review.id);}
  if(route.journey){
    put('flow',route.journey.kind);
    if(route.journey.kind==='add-chain'){writeScope('source_',route.journey.source);put('return',route.journey.returnTo);}
    const d=route.journey.destination;
    if(d){put('destination_chain',d.chain);put('destination_chain_id',d.chainId);if(d.scope){
      if(d.scope.chain!==d.chain||d.scope.chainId!==d.chainId)throw new Error('Invalid destination scope');
      put('destination_safe',d.scope.safe);put('destination_address',d.scope.address.toLowerCase());
    }}
  }
  const result=q.toString();
  if(parseOwnerNavigation(result).kind!=='route')throw new Error('Invalid navigation intent');
  return '?'+result;
}
export interface NetworkIdentity {chain:string;chain_id:number}
export interface ManagedSafeIdentity {name:string;chain:string;safe:string;/** Connected, and Orbit can't confirm it is the user's: never a wallet to choose. */ownership_not_confirmed?:boolean}
export interface CatalogIdentity {package_id:string;name:string;curator:{id:string};tier?:string;chains?:number[]}
export interface NavigationSnapshot {
  // undefined means unavailable/not loaded, [] means authoritative empty response.
  networks?: readonly NetworkIdentity[];
  safes?: readonly ManagedSafeIdentity[];
  catalog?: readonly CatalogIdentity[];
  /** Adapter reads exact reference from server. No read capability => unavailable.
   * 'matched' means this reference belongs to this scope, NOT signed/executed/paid/active. */
  resolveReview?: (reference:ReviewReference,scope:SafeScope)=>'matched'|'missing'|'mismatch'|'unavailable';
  /** The machine the onboarding status names as this setup's Safe. */
  setupMachine?: string;
}
export type Resolution = {kind:'resolved';route:OwnerRoute;package?:CatalogIdentity} | {
  kind:'recovery';route:OwnerRoute;issues:NavigationIssue[];
};
/** Pure comparison of navigation identity against fresh host reads. It picks
 * no Safe by default, with one exception: initial setup takes the deployed Safe
 * the onboarding status names as its own; anything else still asks. */
export function resolveOwnerNavigation(route:OwnerRoute,snapshot:NavigationSnapshot):Resolution {
  // Defensive validation also protects JS/history-state callers.
  let normalized:OwnerRoute;
  try {const p=parseOwnerNavigation(serializeOwnerNavigation(route));if(p.kind!=='route')throw new Error();normalized=p.route;}
  catch {return {kind:'recovery',route,issues:[{code:'invalid_route',field:'navigation'}]};}
  const issues:NavigationIssue[]=[];
  const fail=(code:string,field:string)=>issues.push({code,field});
  const checkNetwork=(chain:string,id:number,field:string)=>{
    if(!snapshot.networks){fail('unavailable_networks',field);return;}
    const rows=snapshot.networks.filter(n=>n.chain===chain);
    if(rows.length!==1)fail(rows.length?'ambiguous_network':'unknown_network',field);
    else if(rows[0].chain_id!==id)fail('stale_network',field);
  };
  const checkScope=(s:SafeScope,field:string)=>{
    checkNetwork(s.chain,s.chainId,field);
    if(!snapshot.safes){fail('unavailable_safes',field);return;}
    const rows=snapshot.safes.filter(row=>row.name===s.safe);
    if(rows.length!==1)fail(rows.length?'ambiguous_safe':'unknown_safe',field);
    else if(rows[0].chain!==s.chain||rows[0].safe.toLowerCase()!==s.address.toLowerCase())fail('stale_safe',field);
  };
  if(normalized.scope)checkScope(normalized.scope,'scope');
  if(normalized.returnTo?.scope)checkScope(normalized.returnTo.scope,'return_scope');
  // Initial setup's Safe is the one the onboarding status names.
  // Once it is deployed there is nothing to choose; never pick by count (a
  // different real Safe on the network is not this setup's). Add-a-chain
  // links still ask, even for a unique one.
  if(normalized.journey?.kind==='initial'&&normalized.journey.destination&&!normalized.journey.destination.scope&&snapshot.safes&&snapshot.setupMachine){
    const d=normalized.journey.destination;
    const real=snapshot.safes.filter(s=>s.name===snapshot.setupMachine&&s.chain===d.chain&&!/^0x0{40}$/i.test(s.safe));
    if(real.length===1){
      const scope={safe:real[0].name,chain:d.chain,chainId:d.chainId,address:real[0].safe};
      normalized={...normalized,...(normalized.scope?{}:{scope}),journey:{...normalized.journey,destination:{...d,scope}}};
    }
  }
  const journey=normalized.journey;
  if(journey){
    if(journey.kind==='add-chain')checkScope(journey.source,'source');
    if(journey.destination){
      const d=journey.destination;checkNetwork(d.chain,d.chainId,'destination');
      if(d.scope)checkScope(d.scope,'destination');
      else if(snapshot.safes===undefined)fail('unavailable_safes','destination');
      else if(snapshot.safes.some(s=>s.chain===d.chain&&!s.ownership_not_confirmed&&!/^0x0{40}$/i.test(s.safe)))fail('destination_selection_required','destination');
    }
  }
  let selectedPackage:CatalogIdentity|undefined;
  // The Packages page reads the catalog itself and says when a package isn't in it.
  if(normalized.packageId&&normalized.page!=='packages'){
    if(!snapshot.catalog)fail('unavailable_catalog','package');
    else {
      const rows=snapshot.catalog.filter(p=>p.package_id===normalized.packageId && (!p.chains||p.chains.includes(normalized.scope!.chainId)));
      if(rows.length!==1)fail(rows.length?'ambiguous_package':'unknown_package','package');
      else selectedPackage=rows[0];
    }
  }
  // Resolve references only after identity checks succeed. The adapter still checks exact scope itself.
  if(normalized.review && issues.length===0){
    let result:ReturnType<NonNullable<NavigationSnapshot['resolveReview']>>='unavailable';
    try{result=snapshot.resolveReview?.(normalized.review,normalized.scope!)??'unavailable';}catch{/* unavailable stays unknown */}
    if(result!=='matched')fail('review_'+result,'review');
  }
  return issues.length?{kind:'recovery',route:normalized,issues}:{kind:'resolved',route:normalized,...(selectedPackage?{package:selectedPackage}:{})};
}
/** Structural match to the existing api.ts ReviewedBatchIdentity; never includes signing material. */
export function reviewedBatchIdentity(route:OwnerRoute): {safe:string;expected_safe:string;expected_chain_id:number;safe_tx_hash:string}|null {
  if(!route.scope||route.review?.kind!=='batch')return null;
  return {safe:route.scope.safe,expected_safe:route.scope.address,expected_chain_id:route.scope.chainId,safe_tx_hash:route.review.safeTxHash};
}
/** A location stored earlier (page manage/policy with a section or settings sub-section) re-mapped to its Settings group and item; new shapes pass through unchanged. */
export function canonicalLocation(stored: LocationIntent | (Omit<LocationIntent,'page'|'section'> & {page:string;section?:string;settings?:string})): LocationIntent {
  const {page,section,settings,...rest} = stored as {page:string;section?:string;settings?:string} & Record<string,unknown>;
  const target = legacySettingsTarget(page, section ?? null, settings ?? null);
  if (!target) return stored as LocationIntent;
  return {...(rest as Omit<LocationIntent,'page'|'section'>), page:'settings', group:target.group, item:target.item};
}
export function canonicalRoute(route: OwnerRoute): OwnerRoute {
  const mapped = canonicalLocation(route as LocationIntent) as OwnerRoute;
  return route.returnTo ? {...mapped, returnTo: canonicalLocation(route.returnTo)} : mapped;
}
export interface NavigationState {revision:number;current:ParseResult}
export type NavigationEvent = {type:'navigate';route:OwnerRoute} | {type:'reload'|'popstate';search:string};
/** Browser owns history. Every transition invalidates host read results via revision, including back/forward. */
export function reduceOwnerNavigation(state:NavigationState,event:NavigationEvent):NavigationState {
  let current:ParseResult;
  if(event.type==='navigate'){
    try{current=parseOwnerNavigation(serializeOwnerNavigation(canonicalRoute(event.route)));}catch{current={kind:'recovery',issues:[{code:'invalid_route',field:'navigation'}]};}
  } else current=parseOwnerNavigation(event.search);
  return {revision:state.revision+1,current};
}
