// Editing a rule in the units the page shows it in. Percentages are typed as
// percent (up to 2 decimals) and saved as basis points; waiting times are a
// number plus an explicit unit (minutes, hours, days) and saved as seconds.
// The unit is always on screen, so typing 5 meaning minutes can never set
// 5 seconds. Errors are plain sentences, never type names.
import {useEffect,useMemo,useState} from 'react';

export type DurUnit='seconds'|'minutes'|'hours'|'days';
export type UnitFmt='bps'|'dur';
const SECONDS:Record<DurUnit,number>={seconds:1,minutes:60,hours:3600,days:86400};
const WHOLE=/^(0|[1-9][0-9]*)$/;

/** The largest unit that shows a wire number of seconds exactly. */
export function bestUnit(seconds:number):DurUnit {
 for(const u of ['days','hours','minutes'] as const)if(seconds>0&&seconds%SECONDS[u]===0)return u;
 return seconds===0?'minutes':'seconds';
}
/** The units offered: minutes, hours and days, plus seconds only when the current value needs it. */
export function unitsFor(wire:string|null|undefined):DurUnit[] {
 const n=Number(wire);
 return WHOLE.test(String(wire??''))&&n%60!==0?['seconds','minutes','hours','days']:['minutes','hours','days'];
}
/** A wire value (basis points or seconds) as the owner edits it. */
export function editorParts(fmt:UnitFmt,wire:string|null|undefined):{amount:string;unit:DurUnit|null} {
 const w=String(wire??'').trim();
 if(!WHOLE.test(w))return {amount:'',unit:fmt==='dur'?'minutes':null};
 const n=Number(w);
 if(fmt==='bps')return {amount:String(+(n/100).toFixed(2)),unit:null};
 const unit=bestUnit(n);
 return {amount:String(n/SECONDS[unit]),unit};
}
/** What the owner typed, back to the wire value, or a plain reason it can't be used. */
export function wireFrom(fmt:UnitFmt,amount:string,unit:DurUnit|null):{wire:string}|{error:string} {
 const a=amount.trim();
 if(fmt==='bps'){
  if(!/^(0|[1-9][0-9]*)(\.[0-9]{1,2})?$|^0?\.[0-9]{1,2}$/.test(a)||Number(a)>100)return {error:'Enter a percentage from 0 to 100, with up to 2 decimals.'};
  return {wire:String(Math.round(Number(a)*100))};
 }
 const u=unit??'minutes';
 if(!WHOLE.test(a))return {error:`Enter a whole number of ${u}.`};
 const seconds=Number(a)*SECONDS[u];
 if(!Number.isSafeInteger(seconds)||seconds>10*365*86400)return {error:'Enter a time of up to 10 years.'};
 return {wire:String(seconds)};
}

/**
 * The input itself. The parent gets the wire value when it is usable, or the plain error when it isn't; on
 * an error the parent keeps its last usable value and blocks Review, so a half-typed value is never signed.
 */
export function UnitInput({fmt,wire,label,disabled=false,invalid=false,onChange}:{
 fmt:UnitFmt;wire:string|null|undefined;label:string;disabled?:boolean;invalid?:boolean;
 onChange:(next:{wire:string}|{error:string})=>void;
}) {
 const [parts,setParts]=useState(()=>editorParts(fmt,wire));
 // Recomputed with the live value, and always keeping the unit in use, so the picker never selects a missing option.
 const units=useMemo(()=>{const base=unitsFor(wire);return parts.unit&&!base.includes(parts.unit)?(['seconds','minutes','hours','days'] as DurUnit[]).filter(u=>base.includes(u)||u===parts.unit):base;},[wire,parts.unit]);
 // `wire` is the live value that will be submitted. Whenever it differs from what is typed (a remount, a
 // discard, a new reading), the input shows it, so what is on screen is always what gets signed. While it
 // matches, what is typed stays as typed ("1.50" is not collapsed to "1.5" mid-keystroke).
 useEffect(()=>{setParts(p=>{const w=wireFrom(fmt,p.amount,p.unit);return 'wire' in w&&w.wire===String(wire??'').trim()?p:editorParts(fmt,wire);});},[wire,fmt]);
 const set=(amount:string,unit:DurUnit|null)=>{setParts({amount,unit});onChange(wireFrom(fmt,amount,unit));};
 return <span className="v-unit" data-unit={fmt}>
  <input className="v-input" type="text" inputMode="decimal" aria-label={fmt==='bps'?`${label}, in percent`:`${label}, in ${parts.unit??'minutes'}`} aria-invalid={invalid||undefined}
   disabled={disabled} value={parts.amount} onChange={e=>set(e.target.value,parts.unit)}/>
  {fmt==='bps'?'%':<select className="v-input v-unit-pick" aria-label={`${label}: unit`} disabled={disabled} value={parts.unit??'minutes'} onChange={e=>set(parts.amount,e.target.value as DurUnit)}>
   {units.map(u=><option key={u} value={u}>{u}</option>)}
  </select>}
 </span>;
}
