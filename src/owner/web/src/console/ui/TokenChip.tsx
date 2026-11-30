import {LetterMark} from './LetterMark';
/** A token's symbol, optionally linking to its page on a block explorer.
 * No logos: there is no signed logo data yet, so a letter stands in. */
export function TokenChip({symbol,href,title}:{symbol:string;href?:string|null;title?:string}) {
 const body=<><LetterMark text={symbol}/>{symbol}</>;
 return href
  ?<a className="v-tok" href={href} target="_blank" rel="noreferrer" title={title}>{body}<span className="v-sr"> (opens the block explorer)</span></a>
  :<span className="v-tok" title={title}>{body}</span>;
}
