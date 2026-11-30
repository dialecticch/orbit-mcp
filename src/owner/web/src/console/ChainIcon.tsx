import hyperevm from '../assets/chains/hyperevm.png';
import base from '../assets/chains/base.svg';
import ethereum from '../assets/chains/ethereum.svg';
import arbitrum from '../assets/chains/arbitrum.svg';
import optimism from '../assets/chains/optimism.svg';
const icons:Record<string,string>={hyperevm,'999':hyperevm,base,mainnet:ethereum,ethereum,arbitrum,optimism,'8453':base,'1':ethereum,'42161':arbitrum,'10':optimism};
/** The bundled icon for a chain key or id; undefined when there is none. */
export const chainIcon=(chain:string):string|undefined=>icons[chain.toLowerCase()];
export function ChainIcon({chain}:{chain?:string|null}){const icon=chain?icons[chain.toLowerCase()]:undefined;return icon?<img className="chain-icon" src={icon} alt="" title={chainName(chain!)}/>:<span className="chain-icon chain-icon-unknown" aria-label={chain?chainName(chain):'Chain unavailable'} title={chain?chainName(chain):'Chain unavailable'}>·</span>;}

const names:Record<string,string>={base:'Base','8453':'Base',mainnet:'Ethereum',ethereum:'Ethereum',eth:'Ethereum','1':'Ethereum',hyperevm:'HyperEVM','999':'HyperEVM',arbitrum:'Arbitrum','42161':'Arbitrum',optimism:'Optimism',op:'Optimism','10':'Optimism',robinhood:'Robinhood','4663':'Robinhood'};
/** The networks Orbit supports, by chain id, for pickers. Names come from chainName. */
export const NETWORK_IDS=['1','8453','10','999','4663'] as const;
/** The proper network name for a chain key or id. An unknown key is shown capitalized, never as a raw lowercase key. */
export const chainName=(chain:string|number)=>{const key=String(chain);return names[key.toLowerCase()]??(key.charAt(0).toUpperCase()+key.slice(1));};
