// Orbit's sentence when the catalog asks the owner to confirm their country (the agent runs on a computer in the US):
// the sentence as Orbit sent it, with its link as a link. Used by the access-code step and by the access-key step.

/** The only page a residence link may open. */
export const RESIDENCE_LINK_PREFIX='https://feed.dialectic.com/residence/';
/** Orbit's codes for "confirm your country" and "not confirmed yet". */
export const RESIDENCE_CODES=['residence_check_needed','residence_check_pending'] as const;
export type ResidenceCode=typeof RESIDENCE_CODES[number];
export const isResidenceCode=(code?:string|null):code is ResidenceCode=>RESIDENCE_CODES.includes(code as ResidenceCode);
/** The curator's residence page and nothing else. */
export const isResidenceLink=(link?:string|null):link is string=>
 !!link&&link.startsWith(RESIDENCE_LINK_PREFIX)&&/^[A-Za-z0-9_-]{1,128}$/.test(link.slice(RESIDENCE_LINK_PREFIX.length));

/** The sentence with its link clickable. A link that isn't the residence page is never made a link. */
export function ResidenceWords({message,link}:{message:string;link?:string|null}){
 const at=isResidenceLink(link)?message.lastIndexOf(link):-1;
 if(!isResidenceLink(link)||at<0)return <p className="wz-lede" role="status" data-residence>{message}</p>;
 return <p className="wz-lede" role="status" data-residence>
  {message.slice(0,at)}<a href={link} target="_blank" rel="noreferrer">{link}</a>{message.slice(at+link.length)}
 </p>;
}
