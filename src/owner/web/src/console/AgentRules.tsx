// The agent rules on the Rules page: the signed mandate, edited in place and signed once. Edits go through
// `propose_global_mandate` (the interview gives every field with its signed baseline; the submit sends the full
// answer set with `expected_base`). The result is a proposal signed in the mandate review. Nothing here signs or activates anything.
import {useEffect,useRef,useState} from 'react';
import {consoleCall,refusalData} from '../api';
import {mandateFieldHint,proposeBlockedReason,visibleFields,withFieldChange,type Field,type Interview} from './MandatePanel';
import {UnitInput} from './UnitInput';
import {belowMinimum,changedFields,notBelowPair,editorUnit,type RuleDef} from './rulesModel';

/** Orbit's answer when the agent's proposal is no longer the one waiting (replaced, declined or expired). */
export const PROPOSAL_GONE='Your agent’s proposal is no longer waiting, so nothing was sent. Your rules are shown as they’re signed now. Make your changes again here.';
const proposalGone=(e:unknown)=>refusalData(e)?.code==='proposal_not_pending';
/** What an edit starts from: the agent's suggestion if any, else what is signed now. */
const prefillOf=(f:Field)=>f.suggested_value??f.baseline??'';
/** Editing on top of the agent's pending proposal starts from that proposal's own values (Orbit's `baseline` there). */
const prefillFrom=(f:Field,merged:boolean)=>merged?f.baseline??'':prefillOf(f);

export function RuleEditor({field,def,label,value,disabled,onChange,onInvalid}:{field:Field;def?:RuleDef;label:string;value:string;disabled:boolean;onChange:(v:string)=>void;onInvalid:(error:string|null)=>void}) {
 if(def?.options){
  const known=def.options.some(o=>o.value===value.trim().toLowerCase());
  return <select className="v-input" aria-label={label} disabled={disabled} value={known?value.trim().toLowerCase():value} onChange={e=>onChange(e.target.value)}>
   {!known&&<option value={value}>{value.trim()?value:'Choose'}</option>}
   {def.options.map(o=><option key={o.value} value={o.value}>{o.label}</option>)}
  </select>;
 }
 // Percentages and waiting times are edited in the units shown, never raw basis points or seconds.
 if(def?.fmt==='bps'||def?.fmt==='dur')return <UnitInput fmt={def.fmt} wire={value} label={label} disabled={disabled} onChange={next=>{if('wire' in next){onInvalid(null);onChange(next.wire);}else onInvalid(next.error);}}/>;
 const {pre,suf}=editorUnit(def?.fmt??'text');
 return <span className="v-unit">{pre}<input className="v-input" type="text" aria-label={label} disabled={disabled} value={value} placeholder={mandateFieldHint(field)} onChange={e=>onChange(e.target.value)}/>{suf}</span>;
}

const prefill=(iv:Interview,merged=false)=>Object.fromEntries(iv.fields.map(f=>[f.field,prefillFrom(f,merged)]));
interface Proposed {proposal_id:string}
interface OwnerTargets {targets?:{label?:string|null;recipient?:string|null}[]}

/** What the Rules page needs from the agent rules: the read, your edits, and the one submit. */
export interface AgentRulesState {
 interview:Interview|null;failed:boolean;retry:()=>void;
 values:Readonly<Record<string,string>>;setValue:(field:string,value:string)=>void;
 errors:Readonly<Record<string,string>>;setInvalid:(field:string,error:string|null)=>void;
 /** Rows on screen whose value differs from what is signed now. */ changed:string[];
 /** Why Review can't go ahead (null: it can, or nothing changed). */ blocked:string|null;
 busy:boolean;error:string|null;
 /** The agent's proposal this edit is on top of, once read. */ readFor:string|null;
 /** The agent's proposal turned out no longer waiting. */ gone:string|null;
 /** Prepares the proposal; its id, or null when nothing was sent. */ submit:()=>Promise<string|null>;
}
/**
 * The agent rules, read once and edited in place.
 * `editing` starts when the person opens a rule. While editing, the rules are read from the agent's proposal still
 * waiting (`based_on_proposal`), your edits go on top, and one signature replaces it. Shown rules stay what is signed now until then.
 */
export function useAgentRules({editing,basedOn=null}:{editing:boolean;basedOn?:string|null}):AgentRulesState {
 const [interview,setInterview]=useState<Interview|null>(null),[failed,setFailed]=useState(false),[tick,setTick]=useState(0);
 const [values,setValues]=useState<Record<string,string>>({}),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 const [invalid,setInvalidMap]=useState<Record<string,string>>({});
 const generation=useRef(0);
 // A proposal Orbit says is no longer waiting is never read or named again; editing falls back to the signed rules.
 const [gone,setGone]=useState<string|null>(null);
 const mergeWith=editing&&basedOn&&basedOn!==gone?basedOn:null,[readFor,setReadFor]=useState<string|null>(null);
 useEffect(()=>{let alive=true;const current=++generation.current;setFailed(false);setInterview(null);
  const read=(args:Record<string,unknown>)=>consoleCall<Interview>('propose_global_mandate',args).then(iv=>{if(!Array.isArray(iv?.fields))throw new Error('unreadable');return iv;});
  // On top of the agent's proposal, rows start from the proposal's values but are compared with what is
  // signed now, so the agent's own changes are marked as changes too, never hidden. Both reads or neither.
  Promise.all([read(mergeWith?{based_on_proposal:mergeWith}:{}),mergeWith?read({}):null]).then(([iv,signed])=>{if(!alive)return;
   const now=signed?new Map(signed.fields.map(f=>[f.field,f.baseline])):null;
   setValues(prefill(iv,!!mergeWith));
   setInterview(now?{...iv,fields:iv.fields.map(f=>now.has(f.field)?{...f,baseline:now.get(f.field)??null}:f)}:iv);setReadFor(mergeWith);})
   .catch(e=>{if(!alive)return;if(mergeWith&&proposalGone(e)){setGone(mergeWith);return;}setFailed(true);});
  return()=>{alive=false;if(generation.current===current)generation.current++;};
 },[tick,mergeWith]);
 // Leaving edit mode without signing discards every edit.
 useEffect(()=>{if(!editing&&interview){setValues(prefill(interview));setError(null);setInvalidMap({});}},[editing]); // eslint-disable-line react-hooks/exhaustive-deps
 const fields=interview?.fields??[];
 const changed=interview?changedFields(fields,values):[];
 const undecided=fields.filter(f=>!(values[f.field]??'').trim()).length;
 // Only rows on screen can block: a row hidden by another answer is not submitted from a stale error.
 const onScreen=new Set(visibleFields(fields,values).map(f=>f.field));
 // Orbit's own minimums are checked here too; a typing error on the same row wins.
 const tooLow=Object.fromEntries(fields.filter(f=>onScreen.has(f.field)).flatMap(f=>{const e=belowMinimum(f,values[f.field])??notBelowPair(f,values,fields);return e?[[f.field,e]]:[];}));
 const all={...tooLow,...invalid};
 const errors=Object.fromEntries(Object.entries(all).filter(([k])=>onScreen.has(k)));
 const blocked=!interview?null:Object.keys(errors).length?'Fix the values marked in red first.':changed.length?proposeBlockedReason({busy,proposed:false,hasBase:!!interview.base_fingerprint,undecided,changed:true}):null;
 const submit=async():Promise<string|null>=>{
  if(!interview||busy||blocked||!changed.length||!interview.base_fingerprint)return null;const current=generation.current;setBusy(true);setError(null);
  try{const r=await consoleCall<Proposed>('propose_global_mandate',{answers:values,expected_base:interview.base_fingerprint,...(readFor?{based_on_proposal:readFor}:{})});return current===generation.current?r.proposal_id:null;}
  catch(e){if(current!==generation.current)return null;if(readFor&&proposalGone(e)){setGone(readFor);return null;}setError('Orbit couldn’t prepare these rules. Nothing changed. Check the values and try again.');return null;}
  finally{if(current===generation.current)setBusy(false);}
 };
 return {interview,failed,retry:()=>setTick(t=>t+1),values,setValue:(field,value)=>setValues(v=>withFieldChange(v,field,value)),
  errors,setInvalid:(field,e)=>setInvalidMap(old=>{const{[field]:_,...rest}=old;return e?{...rest,[field]:e}:rest;}),
  changed,blocked,busy,error,readFor,gone,submit};
}

/** Plain names for the wallets the agent may send to, from Orbit's saved names (lowercase keys). */
export function useTargetNames(safe:string|null|undefined):Record<string,string> {
 const [names,setNames]=useState<Record<string,string>>({});
 useEffect(()=>{if(!safe)return;let alive=true;
  consoleCall<OwnerTargets>('list_owner_targets',{safe}).then(r=>{if(!alive)return;const out:Record<string,string>={};for(const t of Array.isArray(r?.targets)?r.targets:[])if(t?.recipient&&t.label)out[t.recipient.toLowerCase()]=t.label;setNames(out);}).catch(()=>{});
  return()=>{alive=false;};
 },[safe]);
 return names;
}
