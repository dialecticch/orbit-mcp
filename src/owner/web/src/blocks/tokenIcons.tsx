import {ICON_SVG} from './tokenIconData';

/** Where a token lives. `address` is the contract; leave it out for the network's own coin
 * (ETH on Ethereum or Base, HYPE on HyperEVM). On Hyperliquid, `symbol` is the coin name there. */
export interface TokenRef {symbol:string;chain?:string|number|null;address?:string|null}

const CHAIN:Record<string,number|'hyperliquid'>={
 '1':1,ethereum:1,mainnet:1,'8453':8453,base:8453,'10':10,optimism:10,'999':999,hyperevm:999,hyperliquid:'hyperliquid',
};
/** Contract → icon. A symbol alone never picks an icon: many tokens share a symbol (PRIME is two different tokens).
 * Ethereum and Base rows come from web3icons' own metadata; WETH and the Optimism and HyperEVM USDC rows are the
 * addresses in Orbit's known_tokens (src/erc20_allowlist.rs). */
const BY_ADDRESS:Record<string,string>={
 '1:0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48':'USDC','8453:0x833589fcd6edb6e08f4c7c32d4f71b54bda02913':'USDC',
 '10:0x0b2c639c533813f4aa9d7837caf62653d097ff85':'USDC','999:0xb88339cb7199b77e23db6e890353e22632ba630f':'USDC',
 '1:0xc02aaa39b223fe8d0a0e5c4f27ead9083c756cc2':'ETH','8453:0x4200000000000000000000000000000000000006':'ETH','10:0x4200000000000000000000000000000000000006':'ETH',
 '1:0xdac17f958d2ee523a2206206994597c13d831ec7':'USDT',
 '1:0x6b175474e89094c44da98b954eedeac495271d0f':'DAI','8453:0x50c5725949a6f0c72e6c4a641f24049a917db0cb':'DAI',
 '1:0x4c9edd5852cd905f086c759e8383e09bff1e68b3':'USDE',
 '1:0x40d16fc0246ad3160ccc09b8d0d3a2cd28ae6c2f':'GHO',
 '1:0x6c3ea9036406852006290770bedfcaba0e23a0e8':'PYUSD',
 '1:0x2260fac5e5542a773aa44fbcfedf7c193bc2c599':'WBTC',
 '1:0xcbb7c0000ab88b473b1f5afd9ef808440eed33bf':'CBBTC','8453:0xcbb7c0000ab88b473b1f5afd9ef808440eed33bf':'CBBTC',
 '1:0xbe9895146f7af43049ca1c1ae358b0541ea49704':'CBETH','8453:0x2ae3f1ec7f1f5012cfeab0185bfc7aa3cf0dec22':'CBETH',
 '1:0x45804880de22913dafe09f4980848ece6ecbaf78':'PAXG',
 '1:0x68749665ff8d2d112fa859aa293f07a622782f38':'XAUT',
};
/** The network's own coin, when there is no contract. */
const NATIVE:Record<number,string>={1:'ETH',8453:'ETH',10:'ETH',999:'HYPEREVM'};
/** Hyperliquid names each coin once, so its name is its identity there (spot balance or perp). */
const HYPERLIQUID:Record<string,string>={BTC:'BTC',ETH:'ETH',HYPE:'HYPEREVM',USDC:'USDC'};

/** The main colour of each mark, for chart segments and share bars. Grey when there is no icon. */
const MARK_COLOR:Record<string,string>={USDC:'#2775ca',USDT:'#26a17b',DAI:'#f5ac37',USDE:'#5a5a5a',GHO:'#9d8ce8',PYUSD:'#0070e0',
 ETH:'#627eea',CBETH:'#0052ff',BTC:'#f7931a',WBTC:'#f7931a',CBBTC:'#0052ff',PAXG:'#e4ce4d',XAUT:'#d4a84b',HYPEREVM:'#50d2c1'};
export const NO_ICON_COLOR='#8a8a91';

/** The icon for a token, or null when letters should stand in. */
export function iconKey(t:TokenRef):string|null {
 const chain=t.chain==null?undefined:CHAIN[String(t.chain).toLowerCase()];
 if(chain===undefined)return null;
 if(chain==='hyperliquid')return HYPERLIQUID[t.symbol.toUpperCase()]??null;
 if(!t.address)return NATIVE[chain]??null;
 return BY_ADDRESS[`${chain}:${t.address.toLowerCase()}`]??null;
}
export const markColor=(t:TokenRef)=>MARK_COLOR[iconKey(t)??'']??NO_ICON_COLOR;

/** Up to two letters: a lowercase prefix is skipped (wstETH → ET, sUSDe → US, NVDAc → NV). */
export function letters(symbol:string):string {
 const s=symbol.trim();
 if(!s)return '·';
 return [...s.replace(/^[a-z]+(?=[A-Z])/,'')].slice(0,2).join('').toUpperCase();
}

const uri=(svg:string)=>'data:image/svg+xml,'+encodeURIComponent(svg);
const URIS:Record<string,string>={};
const icon=(k:string)=>URIS[k]??=uri(ICON_SVG[k]);

/** A round token mark. Decorative: the symbol is always written next to it, so it is hidden from screen readers.
 * Drawn as an <img> from a data URI, so the SVG can't touch the page and its ids can't clash. */
export function TokenIcon({token,size='md'}:{token:TokenRef;size?:'sm'|'md'}) {
 const k=iconKey(token);
 const cls=`b-tok ${size}`;
 return k&&ICON_SVG[k]
  ?<span className={cls} aria-hidden="true"><img src={icon(k)} alt="" width={size==='sm'?20:28} height={size==='sm'?20:28}/></span>
  :<span className={`${cls} letters`} aria-hidden="true">{letters(token.symbol)}</span>;
}

/** Network marks. Hyperliquid has no mark of its own in web3icons; it is part of HyperEVM's chain, so it shows that mark. */
const NETWORK_MARK:Record<string,string>={'1':'NET_ETHEREUM','8453':'NET_BASE','10':'NET_OPTIMISM','999':'HYPEREVM',hyperliquid:'HYPEREVM'};
export function networkKey(chain:string|number):string|null {
 const c=CHAIN[String(chain).toLowerCase()];
 return c===undefined?null:NETWORK_MARK[String(c)]??null;
}
/** A network's round mark, decorative (the network's name is always written next to it). Letters when unknown. */
export function NetworkIcon({chain,name,size='sm'}:{chain:string|number;name?:string;size?:'sm'|'md'}) {
 const k=networkKey(chain);
 return k&&ICON_SVG[k]
  ?<span className={`b-tok ${size} b-net`} aria-hidden="true"><img src={icon(k)} alt="" width={size==='sm'?20:28} height={size==='sm'?20:28}/></span>
  :<span className={`b-tok ${size} b-net letters`} aria-hidden="true">{letters(name??String(chain))}</span>;
}
/** Several network marks overlapping, for a holding spread over networks. Names go to screen readers once. */
export function NetworkPile({chains,names}:{chains:(string|number)[];names:string[]}) {
 return <span className="b-pile">{chains.map(c=><NetworkIcon key={String(c)} chain={c}/>)}<span className="b-sr">{names.join(', ')}</span></span>;
}
