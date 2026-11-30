// Orbit's Terms sentence as the page shows it: the text Orbit served, with each web address in it shown as a linked word,
// never as a raw address. Used by the setup screen and by the console (the banner and the checkout card), so both read the same.
import {Fragment,type ReactNode} from 'react';
import type {TermsStatus} from './api';

/** The word the Terms address shows as. */
export const TERMS_LINK_WORD='Terms';
/** The word the Privacy Policy address shows as. */
export const PRIVACY_LINK_WORD='Privacy Policy';

/** What stands between two links that the text puts side by side, so they read as two items and not as one run of words. */
export const LINK_SEPARATOR=' · ';

/** A label the sentence already gives an address ("Terms: <address>"): from the link word to the colon, plain words only. */
const LABEL=/^[A-Za-z ,'’-]{1,60}$/;

type Piece=string|{href:string;words:string};

/** The served text cut at its addresses. Where the text already names an address ("Terms: <address>"), that name becomes the
 *  link and the colon and address go; otherwise the address is replaced by its word. An address that isn't in the text is
 *  added at the end (the Terms only), as before. Two links with nothing but a space between them get [`LINK_SEPARATOR`]:
 *  only what is shown changes, never the served text (the text that is hashed and accepted). */
export function termsPieces(terms:Pick<TermsStatus,'owner_words'|'terms_url'|'privacy_url'>):Piece[] {
 const links=[{href:terms.terms_url,word:TERMS_LINK_WORD,always:true},{href:terms.privacy_url??'',word:PRIVACY_LINK_WORD,always:false}]
  .filter(l=>!!l.href).map(l=>({...l,at:terms.owner_words.indexOf(l.href)})).sort((a,b)=>a.at-b.at);
 const out:Piece[]=[];let from=0;const shown=terms.owner_words;
 for(const l of links.filter(l=>l.at>=0)){
  if(l.at<from)continue;
  let before=shown.slice(from,l.at),words=l.word;
  const named=before.endsWith(': ')?before.lastIndexOf(l.word):-1;
  if(named>=0&&LABEL.test(before.slice(named,-2))){words=before.slice(named,-2);before=before.slice(0,named);}
  if(before)out.push(before);
  out.push({href:l.href,words});
  from=l.at+l.href.length;
 }
 if(from<shown.length)out.push(shown.slice(from));
 for(const l of links.filter(l=>l.at<0&&l.always)){out.push(' ');out.push({href:l.href,words:l.word});}
 const link=(p:Piece|undefined)=>typeof p==='object';
 return out.map((p,i)=>typeof p==='string'&&!p.trim()&&link(out[i-1])&&link(out[i+1])?LINK_SEPARATOR:p);
}

/** The sentence with its links. */
export function TermsWords({terms,rel='noopener noreferrer'}:{terms:Pick<TermsStatus,'owner_words'|'terms_url'|'privacy_url'>;rel?:string}):ReactNode {
 return <>{termsPieces(terms).map((p,i)=>typeof p==='string'?p
  :<Fragment key={i}>{/^https:\/\//.test(p.href)?<a href={p.href} target="_blank" rel={rel}>{p.words}</a>:p.words}</Fragment>)}</>;
}
