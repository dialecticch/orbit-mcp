// Portfolio by purpose: the same three kinds as the dashboard (Spot, DeFi, Perps). A kind with nothing in it is hidden, never
// shown as $0. One kind: no ring. Nothing invested yet: cash, and what happens next. Pure, over the model the Portfolio page
// already trusts.
import {chainName} from './ChainIcon';
import {globalPortfolioModel,holdingGroups,money,visibleHoldingGroups,type GlobalPortfolioSnapshot,type HoldingGroup,type PortfolioRow} from './portfolioModel';

export type Kind='defi'|'spot'|'perps';
export const KIND_ORDER:readonly Kind[]=['defi','spot','perps'];
export const KIND_NAMES:Record<Kind,string>={defi:'DeFi',spot:'Spot',perps:'Perps'};
export const KIND_CAPTIONS:Record<Kind,string>={defi:'vaults, lending, loans',spot:'stocks, cash, tokens',perps:'Hyperliquid'};

/** Stablecoins the owner thinks of as cash. */
const CASH=new Set(['USDC','USDT','DAI','USDS','USDE','PYUSD','GHO','FRAX','LUSD','CRVUSD','USDBC','USDC.E','USD₮0','USDT0']);
export function isCash(row:PortfolioRow):boolean {
 if(row.category!=='spot')return false;
 const symbol=(row.quantity?.split(' ').slice(1).join(' ')||row.name).trim().toUpperCase();
 return CASH.has(symbol)||CASH.has(row.name.trim().toUpperCase());
}

export interface PurposeLine {id:string;name:string;sub:string;value:string;negative:boolean}
export interface PurposeCard {kind:Kind;name:string;total:bigint;totalText:string;caption:string;lines:PurposeLine[];negative:boolean}
export interface Slice {kind:Kind;name:string;fraction:number;percent:string;value:string}
export interface PurposeView {
 /** The headline; null when nothing could be valued. */
 total:string|null;
 /** The whole portfolio could not be valued, so the total is a subtotal of what could. */
 partial:boolean;
 cards:PurposeCard[];
 /** Two or more kinds: the ring's slices. One kind or none: empty. */
 slices:Slice[];
 /** Everything held is cash: nothing is invested yet. */
 cashOnly:boolean;
 /** The networks the filter chips offer, by key and name. */
 networks:{key:string;name:string}[];
 /** Some Safe or account could not be read, so its holdings are missing. */
 unreadable:boolean;
}

function kindOf(g:HoldingGroup):Kind|null {
 const counted=g.rows.filter(r=>r.counted!==false);
 const c=(counted[0]??g.rows[0])?.category;
 return c==='defi'||c==='spot'||c==='perps'?c:c==='transit'?'spot':null;
}
function networkOf(g:HoldingGroup):string|null {
 const r=g.rows[0];
 if(!r)return null;
 if(r.venue==='core')return 'Hyperliquid';
 return r.chain?chainName(r.chain):null;
}
function lineName(g:HoldingGroup,network:string|null):string {
 if(g.rows.length===1&&isCash(g.rows[0]))return 'Cash';
 const n=g.name;
 return network&&n.endsWith(` · ${network}`)?n.slice(0,-(network.length+3)):n.replace(/ · (Base|Ethereum|HyperEVM|Hyperliquid|Arbitrum|Optimism)$/,'');
}
function lineSub(g:HoldingGroup,network:string|null):string {
 const r=g.rows[0];
 const symbol=g.rows.length===1&&isCash(r)?(r.quantity?.split(' ').slice(1).join(' ')||r.name):null;
 const debt=g.linked?'with a loan':g.rows.every(x=>x.debt)?'loan':null;
 return [network,symbol,debt].filter(Boolean).join(' · ');
}

/** A Hyperliquid account: one line per open position (its gain or loss),
 * or the account itself when nothing is open. Never the Safe's name. */
function perpLines(g:HoldingGroup):PurposeLine[]|null {
 if(!g.core&&!g.rows.some(r=>r.venue==='core'&&r.category==='perps'))return null;
 const open=g.rows.filter(r=>r.kind==='exposure');
 if(!open.length)return [{id:g.id,name:'Perp account',sub:'Hyperliquid',value:g.value===null?'Not priced':money(g.value,'USD'),negative:g.value!==null&&g.value<0n}];
 return open.map(r=>({id:r.id,name:r.name,sub:['Hyperliquid',r.quantity].filter(Boolean).join(' · '),value:r.value===null?'—':`${r.value>0n?'+':''}${money(r.value,'USD')}`,negative:r.value!==null&&r.value<0n}));
}

/** The view for one network filter (`'all'` or a network's name). */
/** How many counted holdings have no price (what "couldn't be priced" says). */
export function unpricedCount(rows:PortfolioRow[]):number{return rows.filter(r=>r.counted!==false&&r.value===null).length;}

export function purposeView(doc:GlobalPortfolioSnapshot,network:string='all'):PurposeView {
 const model=globalPortfolioModel(doc);
 const groups=visibleHoldingGroups(model.rows,'USD');
 // Totals count every holding; only the small lines (under $0.50) are hidden, and they show as one "Small balances" line.
 const counted=holdingGroups(model.rows);
 const nets=new Map<string,string>();
 for(const g of groups){const n=networkOf(g);if(n)nets.set(n,n);}
 const shown=network==='all'?groups:groups.filter(g=>networkOf(g)===network);
 const countedShown=network==='all'?counted:counted.filter(g=>networkOf(g)===network);
 const cards:PurposeCard[]=[];
 for(const kind of KIND_ORDER){
  const mine=shown.filter(g=>kindOf(g)===kind);
  const all=countedShown.filter(g=>kindOf(g)===kind);
  const total=all.reduce((s,g)=>s+(g.value??0n),0n);
  const visibleTotal=mine.reduce((s,g)=>s+(g.value??0n),0n);
  // Hidden, never $0: a kind whose holdings add to nothing is not shown.
  if(total===0n&&all.every(g=>g.value===null||g.value===0n))continue;
  const dust=total-visibleTotal;
  const lines=[...mine.flatMap(g=>perpLines(g)??[(()=>{const n=networkOf(g);return {id:g.id,name:lineName(g,n),sub:lineSub(g,n),value:g.value===null?'Not priced':money(g.value,'USD'),negative:g.value!==null&&g.value<0n};})()]),
   ...(dust!==0n?[{id:`${kind}:small`,name:'Small balances',sub:'under $0.50 each',value:money(dust,'USD'),negative:dust<0n}]:[])];
  cards.push({kind,name:KIND_NAMES[kind],total,totalText:money(total,'USD'),caption:kind==='perps'?(lines.length===1&&lines[0].name==='Perp account'?'No open positions · Hyperliquid':`${lines.length} ${lines.length===1?'position':'positions'} · Hyperliquid`):`${lines.length} ${lines.length===1?'holding':'holdings'}`,lines,negative:total<0n});
 }
 const sum=cards.reduce((s,c)=>s+c.total,0n);
 const headline=network==='all'&&model.nav!==null?model.nav:cards.length?sum:null;
 const positive=cards.filter(c=>c.total>0n),posSum=positive.reduce((s,c)=>s+c.total,0n);
 const slices:Slice[]=positive.length>=2&&posSum>0n?positive.map(c=>{const f=Number(c.total*10000n/posSum)/10000;return {kind:c.kind,name:c.name,fraction:f,percent:`${Math.round(f*100)}%`,value:c.totalText};}):[];
 const allGroups=shown.filter(g=>kindOf(g)!==null);
 const cashOnly=allGroups.length>0&&allGroups.every(g=>g.rows.length===1&&isCash(g.rows[0]));
 return {total:headline===null?null:money(headline,'USD'),partial:network==='all'&&model.nav===null&&cards.length>0&&unpricedCount(model.rows)>0,cards,slices,cashOnly,networks:[...nets.keys()].sort().map(n=>({key:n,name:n})),unreadable:doc.safes.some(x=>'error' in x)||(doc.core_accounts??[]).some(c=>(c as {issues?:unknown[]}).issues?.length&&!(c as {accounts?:unknown[]}).accounts?.length)};
}
