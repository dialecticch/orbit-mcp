/* Search and choice over Hyperliquid's markets. The list and the most a wallet may choose both come from Orbit
 * (its market list, and its own bound from src/perp_markets.rs save_at_root). Nothing here is a fixed number. */

/** One market as Orbit lists it, in Hyperliquid's order. */
export interface Market {symbol:string}

/** Names people search by; the list itself only has symbols. Data, not text shown on screen. Taken from the draft. */
export const ALSO_KNOWN_AS:Readonly<Record<string,string>>={BTC:'bitcoin',ETH:'ethereum ether',SOL:'solana',AVAX:'avalanche',DOGE:'dogecoin',
 ADA:'cardano',DOT:'polkadot',LTC:'litecoin',XRP:'ripple',LINK:'chainlink',ATOM:'cosmos',UNI:'uniswap',ARB:'arbitrum',OP:'optimism',
 BCH:'bitcoin cash',XLM:'stellar',XMR:'monero',ZEC:'zcash',FIL:'filecoin',POL:'polygon',HYPE:'hyperliquid',TRX:'tron',BNB:'binance',
 HBAR:'hedera',ALGO:'algorand',TAO:'bittensor',CRV:'curve',LDO:'lido',APT:'aptos',TIA:'celestia',INJ:'injective',ICP:'internet computer',
 ETC:'ethereum classic',DASH:'dash',PAXG:'gold pax'};

export type MatchKind='exact'|'prefix'|'contains'|'name';
export interface MarketHit {symbol:string;match:MatchKind;chosen:boolean;
 /** Hyperliquid's thousand-unit markets (kPEPE): the underlying token. 1 unit = 1,000 of it. */
 thousandOf?:string}
export type SearchCode='all'|'found'|'no_match';

const norm=(s:string)=>s.trim().toLowerCase().replace(/\s+/g,' ');
const thousand=(s:string)=>/^k[A-Z]/.test(s)?s.slice(1):undefined;

/** Search by symbol or common name. Order: exact symbol, then symbols that start with it, then symbols that contain it,
 * then names; Hyperliquid's own order inside each group. An empty query lists everything. */
export function searchMarkets(markets:readonly Market[],query:string,chosen:readonly string[]):{code:SearchCode;hits:MarketHit[]} {
 const q=norm(query),sel=new Set(chosen);
 const hit=(m:Market,match:MatchKind):MarketHit=>{const h:MarketHit={symbol:m.symbol,match,chosen:sel.has(m.symbol)};const t=thousand(m.symbol);if(t)h.thousandOf=t;return h;};
 if(!q)return {code:'all',hits:markets.map(m=>hit(m,'contains'))};
 const qs=q.replace(/ /g,''),groups:Record<MatchKind,MarketHit[]>={exact:[],prefix:[],contains:[],name:[]};
 for(const m of markets){
  const s=m.symbol.toLowerCase(),bare=thousand(m.symbol)?.toLowerCase();
  if(s===qs||bare===qs)groups.exact.push(hit(m,'exact'));
  else if(s.startsWith(qs)||bare?.startsWith(qs))groups.prefix.push(hit(m,'prefix'));
  else if(s.includes(qs))groups.contains.push(hit(m,'contains'));
  else if((ALSO_KNOWN_AS[m.symbol]??'').split(' ').some(w=>w.startsWith(q))||(ALSO_KNOWN_AS[m.symbol]??'').startsWith(q))groups.name.push(hit(m,'name'));
 }
 const hits=[...groups.exact,...groups.prefix,...groups.contains,...groups.name];
 return {code:hits.length?'found':'no_match',hits};
}

export type ToggleCode='added'|'removed'|'limit_reached'|'limit_unknown'|'not_listed';
/** Add or remove one market. `max` is Orbit's bound for one wallet, from Orbit's answer; null when Orbit hasn't said,
 * in which case nothing new is added (removing still works) so the page never guesses a number. */
export function toggleMarket(markets:readonly Market[],chosen:readonly string[],symbol:string,max:number|null):{code:ToggleCode;chosen:string[]} {
 if(chosen.includes(symbol))return {code:'removed',chosen:chosen.filter(s=>s!==symbol)};
 if(!markets.some(m=>m.symbol===symbol))return {code:'not_listed',chosen:[...chosen]};
 if(max===null)return {code:'limit_unknown',chosen:[...chosen]};
 if(chosen.length>=max)return {code:'limit_reached',chosen:[...chosen]};
 return {code:'added',chosen:[...chosen,symbol]};
}
/** Room left, for showing "n of max". Null when Orbit hasn't given its bound. */
export const roomLeft=(chosen:readonly string[],max:number|null)=>max===null?null:Math.max(0,max-chosen.length);
