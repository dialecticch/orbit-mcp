// What Portfolio's "What you hold" card shows, from the portfolio summary. Pure.
// One line per asset: a token held in several places (wallets, lending, Hyperliquid) is one line that opens to each place.
// Asset types (dollars, crypto, stocks) need Orbit's asset class per token, which isn't there yet: until then the card
// splits by kind of place and by network only, and leaves out "Put to work" and "Idle cash".
import type {Holding,HoldingPlace,RingPart,TokenRef} from '../blocks';
import {markColor} from '../blocks';
import {globalPortfolioModel,money,type GlobalPortfolioSnapshot} from './portfolioModel';
import {dollars,signedMoney,wholeMoney,type HoldingLine,type HoldingRow,type PortfolioSummary} from './overviewModel';

/** Where a place sits, with its colour. */
export type PlaceKind='wallet'|'earning'|'trading'|'way';
export const PLACE_KINDS:readonly {key:PlaceKind;label:string;color:string}[]=[
 {key:'wallet',label:'In your wallet',color:'#6f8fd8'},
 {key:'earning',label:'Earning',color:'#3fb08f'},
 {key:'trading',label:'Trading',color:'#d39a3a'},
 {key:'way',label:'On its way',color:'#8a8a91'},
];
const NETWORK_COLORS:Record<string,string>={HyperEVM:'var(--v-n-hyper)',Hyperliquid:'#d39a3a',Base:'#3b6cff',Ethereum:'#8a9df0'};
const NETWORK_CHAIN:Record<string,string>={HyperEVM:'hyperevm',Hyperliquid:'hyperliquid',Base:'base',Ethereum:'ethereum',Optimism:'optimism',Arbitrum:'arbitrum'};
const OTHER_GREYS=['#77767c','#99989e','#bdbcc1'];

export interface PlaceLine extends HoldingPlace {kind:PlaceKind}
/** One extra line under a holding; `order` lines sit indented under their position. */
export interface ExtraLine {text:string;order?:boolean}
export interface AssetLine extends Holding {places:PlaceLine[];/** The largest place's kind. */kind:PlaceKind;/** The extra lines one by one (perp rows), for the page to indent orders. */extraLines?:ExtraLine[]}
export interface HoldingsView {
 lines:AssetLine[];
 byKind:RingPart[];byNetwork:RingPart[];
 /** Lines and places, small balances and money on its way left out. */
 count:number;places:number;
 largest:{symbol:string;value:number;sub:string}|null;
}

/** A protocol as Orbit names it ("morpho"), in title case. */
const protocolName=(p:string|null|undefined)=>p?p.replace(/[-_]+/g,' ').replace(/\b\w/g,c=>c.toUpperCase()):undefined;
const unitOf=(amount:string|null)=>amount?.trim().split(/\s+/).slice(1).join(' ')||null;
const numberOf=(amount:string|null)=>amount?.trim().split(/\s+/)[0]??undefined;
/** The token behind a wallet balance, from its row id (`<chain id>:<wallet>:spot:<token address>:…`) or a Hyperliquid
 *  balance (`core:…:spot:…`). Positions have no token address: letters stand in. */
function tokenOf(row:HoldingRow,symbol:string):TokenRef|undefined {
 if(row.network==='Hyperliquid')return {symbol,chain:'hyperliquid'};
 const m=/^(\d+):0x[0-9a-fA-F]{40}:spot:(0x[0-9a-fA-F]{40})?/.exec(row.id);
 if(m)return {symbol,chain:m[1],...(m[2]?{address:m[2]}:{})};
 return undefined;
}
const chainOf=(network:string)=>NETWORK_CHAIN[network]??network.toLowerCase();

/** An open perp position's lines (Hyperliquid): "Short 1.5 ETH · Cross 3× · Loss -$55.00", then "Margin $500.00 ·
 *  Liquidation $3,450.00" when Orbit sent them, then each open order on that coin in Orbit's own words. */
function positionLines(l:HoldingLine):ExtraLine[] {
 const side=l.label.split(' · ')[1]??'',coin=l.label.replace(/-PERP\b.*/,'');
 const size=l.amount?l.amount.replace(/^[-\u2212]/,''):null;
 const head=[side&&size?`${side} ${size}`:`${coin}${side?` · ${side}`:''}`,l.perp?.leverage??null,
  l.value!==null?`${l.value<0n?'Loss':'Profit'} ${signedMoney(l.value)}`:null].filter(Boolean).join(' · ');
 const facts=[l.perp?.margin!=null?`Margin ${money(l.perp.margin,'USD')}`:null,l.perp?.liquidation!=null&&l.perp.liquidation>0n?`Liquidation ${money(l.perp.liquidation,'USD')}`:null].filter(Boolean).join(' · ');
 return [{text:head},...(facts?[{text:facts}]:[]),...(l.orders??[]).map(text=>({text,order:true}))];
}

function placeOf(row:HoldingRow):{symbol:string;place:PlaceLine;token?:TokenRef;extra?:(string|ExtraLine)[];side?:'Long'|'Short';own?:boolean;lined?:boolean} {
 const value=row.value===null?0:dollars(row.value);
 const base={key:row.id,network:row.network,chain:chainOf(row.network),value};
 if(row.kind==='trading')return {symbol:row.name,own:true,token:{symbol:'HYPE',chain:'hyperliquid'},
  place:{...base,kind:'trading',protocol:'Hyperliquid',position:PLACE_KINDS[2].label},
  extra:[...row.lines.flatMap(positionLines),...(row.orders??[]).map(text=>({text,order:true}))],lined:true};
 if(row.lines.length)return {symbol:row.name,own:true,place:{...base,kind:'earning',protocol:protocolName(row.protocol),position:PLACE_KINDS[1].label},
  extra:[row.lines.map(l=>`${l.label.split(' · ')[0]} ${l.value===null?'':wholeMoney(l.value)}`).join(' · ')]};
 if(row.kind==='earning'){const symbol=unitOf(row.amount)??row.name;return {symbol,place:{...base,kind:'earning',protocol:protocolName(row.protocol),position:row.name,quantity:numberOf(row.amount)}};}
 const symbol=row.name,core=row.network==='Hyperliquid';
 return {symbol,token:tokenOf(row,symbol),place:{...base,kind:core?'trading':'wallet',...(core?{protocol:'Hyperliquid'}:{}),position:core?'Free at Hyperliquid':PLACE_KINDS[0].label,quantity:numberOf(row.amount)}};
}

const total=(xs:{value:number}[])=>xs.reduce((a,x)=>a+x.value,0);
const fmt=(n:number)=>n.toLocaleString('en-US',{maximumFractionDigits:6});

export function holdingsView(summary:PortfolioSummary,doc?:GlobalPortfolioSnapshot|null):HoldingsView {
 const by=new Map<string,{symbol:string;token?:TokenRef;places:PlaceLine[];extra:(string|ExtraLine)[];approx:boolean;own:boolean;last:boolean;unpriced:boolean;lined?:boolean}>();
 for(const g of summary.groups)for(const row of g.rows){
  if(row.id.endsWith(':small')){by.set(row.id,{symbol:'Small balances',places:[{key:row.id,kind:'wallet',network:'',position:row.amount??'',value:row.value===null?0:dollars(row.value)}],extra:[],approx:false,own:true,last:true,unpriced:false});continue;}
  const p=placeOf(row),k=p.own?row.id:`${p.symbol}`;
  const o=by.get(k)??{symbol:p.symbol,places:[],extra:[],approx:false,own:!!p.own,last:false,unpriced:false};
  o.token??=p.token;o.places.push(p.place);o.extra.push(...(p.extra??[]));o.lined||=!!p.lined;o.approx||=row.estimate;o.unpriced||=row.value===null;
  by.set(k,o);
 }
 // Money on its way between networks is counted in the total; it joins its token's line when Orbit names the token.
 if(doc)for(const r of globalPortfolioModel(doc).rows.filter(x=>x.category==='transit')){
  const to=/^Bridge to (.+)$/.exec(r.name)?.[1]??'',sym=r.transit?.token&&/^[A-Za-z][A-Za-z0-9.]{0,11}$/.test(r.transit.token)?r.transit.token:null;
  const place:PlaceLine={key:r.id,kind:'way',network:'',position:to?`On its way to ${to}`:PLACE_KINDS[3].label,value:r.value===null?0:dollars(r.value)};
  const o=(sym&&by.get(sym))||{symbol:sym??PLACE_KINDS[3].label,places:[],extra:[],approx:false,own:!sym,last:false,unpriced:false};
  o.places.push(place);by.set(sym??r.id,o);
 }
 const lines:AssetLine[]=[...by].map(([id,o])=>{
  const value=total(o.places),biggest=[...o.places].sort((a,b)=>b.value-a.value)[0];
  const spots=o.places.filter(p=>p.kind!=='way'),way=total(o.places.filter(p=>p.kind==='way'));
  const nets=[...new Set(o.places.map(p=>p.network).filter(Boolean))];
  const protos=[...new Set(o.places.map(p=>p.protocol).filter((x):x is string=>!!x))];
  const qty=o.places.map(p=>p.quantity?Number(p.quantity.replace(/,/g,'')):NaN);
  const many=o.places.length>1;
  return {id,symbol:o.symbol,...(o.token?{token:o.token}:{}),chains:nets.map(chainOf),type:id,kind:biggest?.kind??'wallet',last:o.last,
   ...(qty.length&&qty.every(Number.isFinite)&&!o.last?{quantity:fmt(qty.reduce((a,b)=>a+b,0))}:{}),
   protocol:protos.join(', ')||undefined,
   position:many?`In ${spots.length} place${spots.length===1?'':'s'}${way>0?` · ${wholeMoney(BigInt(Math.round(way*100))*10n**16n)} on its way`:''}`:biggest?.position??'',
   network:nets.join(', '),value:o.unpriced&&!value?null:value,approx:o.approx,
   ...(o.extra.length?{extra:o.extra.map(x=>typeof x==='string'?x:x.text).join(o.lined?'\n':' · ')}:{}),
   ...(o.lined&&o.extra.length?{extraLines:o.extra.map(x=>typeof x==='string'?{text:x}:x)}:{}),
   places:o.places};
 });
 const kindParts=PLACE_KINDS.map(k=>({key:k.key,label:k.label,color:k.color,value:total(lines.flatMap(l=>l.places).filter(p=>p.kind===k.key))})).filter(p=>p.value>0);
 const nets=new Map<string,number>();
 for(const p of lines.flatMap(l=>l.places))if(p.network)nets.set(p.network,(nets.get(p.network)??0)+p.value);
 let grey=0;
 const netParts=[...nets].filter(([,v])=>v>0).map(([label,value])=>({key:label,label,value,color:NETWORK_COLORS[label]??OTHER_GREYS[grey++%OTHER_GREYS.length]}));
 const counted=lines.filter(l=>!l.last&&l.places.some(p=>p.kind!=='way'));
 const spots=counted.reduce((a,l)=>a+l.places.filter(p=>p.kind!=='way').length,0);
 const big=[...counted].sort((a,b)=>(b.value??0)-(a.value??0))[0];
 const bigSpots=big?.places.filter(p=>p.kind!=='way').length??0;
 return {lines,byKind:kindParts,byNetwork:netParts,count:counted.length,places:spots,
  largest:big&&big.value!==null?{symbol:big.symbol,value:big.value,sub:`${wholeMoney(BigInt(Math.round(big.value*100))*10n**16n)} · ${bigSpots>1?`In ${bigSpots} places`:big.position}`}:null};
}

/** Colours for the table's share bars: each asset its own mark's colour. */
export function lineTypes(lines:readonly AssetLine[]):{key:string;label:string;color:string}[] {
 return lines.map(l=>({key:l.id,label:l.symbol,color:l.token?markColor(l.token):'#8a8a91'}));
}
/** The chain key of a network name, for its mark. */
export const networkChain=chainOf;
