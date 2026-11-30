import type {FeatureDraftStatus} from '../console/featureDraft';
import type {SafeScope} from '../console/ownerNavigation';
// Safe aliases may appear after deployment. Only canonical address and chain
// identify the already reviewed destination; never adopt a polled confirmation.
export function reviewForScope<T extends FeatureDraftStatus>(review:T|null|undefined,chain:string,scope:SafeScope|undefined):T|null {
 const canonical=(value:string)=>({eth:'mainnet',ethereum:'mainnet',op:'optimism',hyperliquid:'hyperevm',hypeevm:'hyperevm'}[value.toLowerCase()]??value.toLowerCase());
 const address=review?.safe_address??review?.draft.safe_address;
 return review&&scope&&canonical(review.chain)===canonical(chain)&&canonical(scope.chain)===canonical(chain)
  &&!!address&&/^0x[0-9a-f]{40}$/i.test(address)&&!/^0x0{40}$/i.test(address)
  &&address.toLowerCase()===scope.address.toLowerCase()?review:null;
}

/** This tab's own explicit review, kept across a reload in the same tab. sessionStorage is per tab, so another tab's
 *  confirmation never counts; the read goes through reviewForScope, so only the same network and wallet match. A failed
 *  storage read or write leaves the review on screen. */
const reviewKey=(kind:'gas'|'allowlist',chain:string)=>`orbit:setup-review:${kind}:${chain.toLowerCase()}`;
export function rememberReview(kind:'gas'|'allowlist',review:FeatureDraftStatus&{chain:string}):void{
 try{if(typeof sessionStorage!=='undefined')sessionStorage.setItem(reviewKey(kind,review.chain),JSON.stringify(review));}catch{/* shown again after a reload */}
}
export function rememberedReview<T extends FeatureDraftStatus>(kind:'gas'|'allowlist',chain:string,scope:SafeScope|undefined):T|null{
 try{
  if(typeof sessionStorage==='undefined')return null;
  return reviewForScope(JSON.parse(sessionStorage.getItem(reviewKey(kind,chain))??'null') as T|null,chain,scope);
 }catch{return null;}
}

/** In this tab, the user is on the package screens for this wallet (after Change, or when the defaults couldn't be taken),
 *  so a reload keeps them there instead of taking the defaults again. Holds no secret. */
const explicitKey=(key:string)=>`orbit:setup-screens:${key}`;
export function rememberExplicitScreens(key:string):void{try{if(typeof sessionStorage!=='undefined')sessionStorage.setItem(explicitKey(key),'1');}catch{/* this visit only */}}
export function explicitScreens(key:string):boolean{try{return typeof sessionStorage!=='undefined'&&sessionStorage.getItem(explicitKey(key))==='1';}catch{return false;}}
