/* Limits as a share of the balance or a fixed amount.
 * The page only previews. Orbit's own answer always decides: pass it to `decide`, and it wins over the page's reading.
 * All amounts are whole cents (integers), shares are basis points (1% = 100). Rounding always goes down: a preview or
 * a conversion never allows more than the person typed. */

export type Limit={kind:'share';bps:number}|{kind:'fixed';cents:number};
export type LimitKey='per_tx'|'daily'|'ask_tx'|'ask_day';

/** What Orbit says about the balance behind shares. The page never works out the 24-hour window itself. */
export type Balance=
 /** Nothing in the wallets yet: shares are shown against the planned start. */
 |{state:'no_money';startCents:number}
 /** Read: `baseCents` is what shares count today (Orbit's base). `nowCents` above it is new money that counts from tomorrow
  * if the balance stays. */
 |{state:'read';baseCents:number;nowCents:number}
 /** Not readable now: Orbit uses min(share × last confirmed base, starting amount). */
 |{state:'unread';lastBaseCents:number|null};

/** Signed numbers from Orbit that a share is measured against. */
export interface Caps {
 /** Starting amounts (`per_tx`, `daily_deployment`): the most while the base is unknown. */
 startingCents:Partial<Record<LimitKey,number>>;
 /** Hard ceilings (`per_tx_ceiling`, `daily_ceiling`). */
 ceilingCents:Partial<Record<LimitKey,number>>;
}

export type ParseCode='empty'|'not_a_number'|'zero'|'too_many_decimals'|'share_over_100';
/** Reads what was typed for one limit. `unit` is the % / $ switch. Up to 2 decimals in both units. */
export function parseLimit(raw:string,unit:'%'|'$'):{ok:true;limit:Limit}|{ok:false;code:ParseCode} {
 const s=raw.replace(/[$,%\s]/g,'');
 if(!s)return {ok:false,code:'empty'};
 if(!/^\d*\.?\d*$/.test(s)||s==='.')return {ok:false,code:'not_a_number'};
 if(/\.\d{3,}$/.test(s.includes('.')?s.replace(/0+$/,''):s))return {ok:false,code:'too_many_decimals'};
 const hundredths=Math.round(Number(s)*100);
 if(hundredths<=0)return {ok:false,code:'zero'};
 if(unit==='%')return hundredths>10_000?{ok:false,code:'share_over_100'}:{ok:true,limit:{kind:'share',bps:hundredths}};
 return {ok:true,limit:{kind:'fixed',cents:hundredths}};
}

/** 'unknown': no balance, no last reading and no starting amount; `cents` is 0 and means nothing. */
export type Basis='today'|'planned_start'|'last_known'|'starting_amount'|'fixed'|'unknown';
export interface Amount {
 /** What the limit is worth now, in cents, rounded down. */
 cents:number;
 /** What it is measured against. */
 basis:Basis;
 /** New money: what it will be worth from tomorrow if the balance stays. Only for shares in the `read` state. */
 tomorrowCents?:number;
 /** The signed ceiling cut it. */
 capped?:boolean;
}
const share=(bps:number,cents:number)=>Math.floor(cents*bps/10_000);
/** a above b, only when both amounts are known. */
const known=(a:Amount,b:Amount)=>a.basis!=='unknown'&&b.basis!=='unknown'&&a.cents>b.cents;

/** What a limit is worth: share × base, never above the ceiling; with an unread balance, min(share × last base,
 * starting amount), or 'unknown' when neither is there. Fixed amounts are what they say. */
export function worth(limit:Limit,key:LimitKey,balance:Balance,caps:Caps):Amount {
 if(limit.kind==='fixed')return {cents:limit.cents,basis:'fixed'};
 const ceiling=caps.ceilingCents[key],cap=(c:number)=>ceiling!==undefined&&c>ceiling?{cents:ceiling,capped:true}:{cents:c};
 if(balance.state==='no_money')return {...cap(share(limit.bps,balance.startCents)),basis:'planned_start'};
 if(balance.state==='unread'){
  const start=caps.startingCents[key];
  const last=balance.lastBaseCents===null?null:share(limit.bps,balance.lastBaseCents);
  if(last===null)return start===undefined?{cents:0,basis:'unknown'}:{...cap(start),basis:'starting_amount'};
  return start!==undefined&&start<last?{...cap(start),basis:'starting_amount'}:{...cap(last),basis:'last_known'};
 }
 const today=cap(share(limit.bps,balance.baseCents));
 if(balance.nowCents>balance.baseCents){const t=cap(share(limit.bps,balance.nowCents));return {...today,basis:'today',tomorrowCents:t.cents,capped:today.capped||t.capped};}
 return {...today,basis:'today'};
}

/** The balance a conversion uses: the same number shares count today. Null when there is none to convert against. */
export function conversionBase(balance:Balance):number|null {
 return balance.state==='read'?balance.baseCents:balance.state==='no_money'?balance.startCents:balance.lastBaseCents;
}
/** % → $ and $ → % when the person flips the switch. Rounded down, so the new value never allows more than the old.
 * Null when there is no balance to convert against (the field is left for the person to fill). */
export function convert(limit:Limit,balance:Balance):Limit|null {
 const b=conversionBase(balance);
 if(!b||b<=0)return null;
 if(limit.kind==='share'){const c=share(limit.bps,b);return c>0?{kind:'fixed',cents:Math.floor(c/100)*100||c}:null;}
 const bps=Math.min(10_000,Math.floor(limit.cents*10_000/b));
 return bps>0?{kind:'share',bps:bps>=100?Math.floor(bps/100)*100:bps}:null;
}

/** Refused: Orbit won't sign it. Hint: allowed, but it says something true the person may not expect. */
export type LimitCode=
 // refused
 |'ask_not_below_limit'          // ask-first amount at or above the limit it sits under (policy/global.rs)
 |'over_ceiling'                 // a fixed amount above the signed ceiling
 // hints
 |'more_than_balance'            // a fixed amount above the whole balance
 |'ask_never_reached'            // the share limit is below a fixed ask-first amount
 |'per_tx_over_daily'            // one action may be more than a whole day
 |'capped_by_ceiling'            // the ceiling, not the share, sets the amount now
 |'counts_from_tomorrow'         // new money: more from tomorrow if the balance stays
 |'based_on_last_known'          // balance unread: last known base or starting amount
 |'based_on_planned_start';      // no money yet
export interface LimitFinding {key:LimitKey;code:LimitCode;level:'refused'|'hint';
 /** The other limit involved (ask_not_below_limit, ask_never_reached, per_tx_over_daily). */
 other?:LimitKey;
 /** Amount that matters for the code, in cents (e.g. the share limit's worth for ask_never_reached). */
 cents?:number}

const PAIRS:[LimitKey,LimitKey][]=[['ask_tx','per_tx'],['ask_day','daily']];
/** All findings for a set of limits. `askFirst` false (mode "never asks") skips everything about ask-first amounts.
 * `edited` names the field the person changed last, so a pair's refusal lands on that field. */
export function checkLimits(limits:Partial<Record<LimitKey,Limit>>,balance:Balance,caps:Caps,{askFirst=true,edited}:{askFirst?:boolean;edited?:LimitKey}={}):LimitFinding[] {
 const out:LimitFinding[]=[];
 const keys=(Object.keys(limits) as LimitKey[]).filter(k=>askFirst||!k.startsWith('ask_'));
 const w=(k:LimitKey)=>worth(limits[k]!,k,balance,caps);
 for(const[lo,hi]of PAIRS){
  const a=limits[lo],b=limits[hi];if(!a||!b||!askFirst)continue;
  const tooHigh=a.kind==='share'&&b.kind==='share'?a.bps>=b.bps:a.kind==='fixed'&&b.kind==='fixed'?a.cents>=b.cents:false;
  if(tooHigh){const on=edited===hi?hi:lo;out.push({key:on,code:'ask_not_below_limit',level:'refused',other:on===lo?hi:lo});continue;}
  // Mixed units: the lower one applies, nothing is refused. Say so when the share sits under a fixed ask amount.
  if(a.kind==='fixed'&&b.kind==='share'){const lim=w(hi);if(lim.basis!=='unknown'&&lim.cents<=a.cents)out.push({key:lo,code:'ask_never_reached',level:'hint',other:hi,cents:lim.cents});}
 }
 const whole=balance.state==='read'?Math.max(balance.baseCents,balance.nowCents):balance.state==='no_money'?balance.startCents:balance.lastBaseCents;
 for(const k of keys){
  const l=limits[k]!;
  if(l.kind==='fixed'){
   const ceiling=caps.ceilingCents[k];
   if(ceiling!==undefined&&l.cents>ceiling){out.push({key:k,code:'over_ceiling',level:'refused',cents:ceiling});continue;}
   if(whole!==null&&whole>0&&l.cents>whole)out.push({key:k,code:'more_than_balance',level:'hint',cents:whole});
  }else{
   const v=w(k);
   if(v.capped)out.push({key:k,code:'capped_by_ceiling',level:'hint',cents:v.cents});
   if(v.tomorrowCents!==undefined)out.push({key:k,code:'counts_from_tomorrow',level:'hint',cents:v.tomorrowCents});
   if(v.basis==='last_known'||v.basis==='starting_amount')out.push({key:k,code:'based_on_last_known',level:'hint',cents:v.cents});
   if(v.basis==='planned_start')out.push({key:k,code:'based_on_planned_start',level:'hint',cents:v.cents});
  }
 }
 const p=limits.per_tx,d=limits.daily;
 if(p&&d){const over=p.kind==='share'&&d.kind==='share'?p.bps>d.bps:known(w('per_tx'),w('daily'));
  if(over)out.push({key:edited==='daily'?'daily':'per_tx',code:'per_tx_over_daily',level:'hint',other:edited==='daily'?'per_tx':'daily'});}
 return out;
}

/** Orbit's answer for a field, when it has given one (a refusal code or an accepted value). */
export interface OrbitVerdict {key:LimitKey;accepted:boolean;code?:string;cents?:number}
/** The page's reading and Orbit's answer side by side. Orbit wins; `differs` flags when the page thought otherwise,
 * so a gap in the page's rules shows up in tests and logs instead of on screen. */
export function decide(key:LimitKey,page:LimitFinding[],orbit?:OrbitVerdict):{key:LimitKey;source:'orbit'|'page';refused:boolean;code?:string;differs:boolean} {
 const mine=page.find(f=>f.key===key&&f.level==='refused');
 if(!orbit)return {key,source:'page',refused:!!mine,code:mine?.code,differs:false};
 return {key,source:'orbit',refused:!orbit.accepted,code:orbit.code,differs:orbit.accepted===!!mine};
}
