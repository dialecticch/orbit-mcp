// Rules > Agent rules: the signed mandate in plain cards, edited in place and signed once. Edits go through
// `propose_global_mandate` (the interview gives every field with its signed baseline; the submit sends the full
// answer set with `expected_base`). The result is a proposal signed in the mandate review. Nothing here signs or activates anything.
import {useEffect,useId,useRef,useState,type ReactNode} from 'react';
import {consoleCall,refusalData} from '../api';
import {AddressLink} from './AddressLink';
import {Card,CardHead,Notice,Savebar} from './ui';
import {mandateFieldHelp,mandateFieldHint,proposeBlockedReason,visibleFields,withFieldChange,type Field,type Interview} from './MandatePanel';
import {UnitInput} from './UnitInput';
import {RULE_GROUPS,TRANSFER_KEYS,agentSavebarMessage,belowMinimum,changedFields,editorUnit,otherRuleLabel,recipientLine,recipients,ruleKey,ruleValue,unplacedFields,type RuleDef,inheritsGlobal} from './rulesModel';

/** A "?" that shows the row's help on hover and on keyboard focus. */
export function HelpTip({text,label}:{text:string;label:string}) {
 const id=useId();
 return <span className="v-tip-wrap"><button type="button" className="v-tip" aria-label={`About ${label}`} aria-describedby={id}>?</button><span role="tooltip" id={id} className="v-tip-text">{text}</span></span>;
}

/** Orbit's answer when the agent's proposal is no longer the one waiting (replaced, declined or expired). */
export const PROPOSAL_GONE='Your agent’s proposal is no longer waiting, so nothing was sent. Your rules are shown as they’re signed now. Make your changes again here.';
const proposalGone=(e:unknown)=>refusalData(e)?.code==='proposal_not_pending';
/** What an edit starts from: the agent's suggestion if any, else what is signed now. */
const prefillOf=(f:Field)=>f.suggested_value??f.baseline??'';
/** Editing on top of the agent's pending proposal starts from that proposal's own values (Orbit's `baseline` there). */
const prefillFrom=(f:Field,merged:boolean)=>merged?f.baseline??'':prefillOf(f);

function RuleEditor({field,def,label,value,disabled,onChange,onInvalid}:{field:Field;def?:RuleDef;label:string;value:string;disabled:boolean;onChange:(v:string)=>void;onInvalid:(error:string|null)=>void}) {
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

function RuleRow({field,def,label,editing,value,error=null,disabled,onChange,onInvalid=()=>{}}:{field:Field;def?:RuleDef;label:string;editing:boolean;value:string;error?:string|null;disabled:boolean;onChange:(v:string)=>void;onInvalid?:(error:string|null)=>void}) {
 const changed=editing&&(value??'').trim()!==(field.baseline??'').trim();
 return <div className={changed?'v-row is-changed':'v-row'} data-rule={ruleKey(field.field)}>
  <span className="v-row-k">{label}<HelpTip text={mandateFieldHelp(field)} label={label}/></span>
  {editing?<span className="v-row-edit"><RuleEditor field={field} def={def} label={label} value={value} disabled={disabled} onChange={onChange} onInvalid={onInvalid}/>{error&&<span className="v-cell-error" role="alert">{error}</span>}</span>:<span className="v-row-v v-num">{ruleValue(field.field,field.baseline)}</span>}
 </div>;
}

export interface AgentRulesViewProps {
 interview:Interview;values:Record<string,string>;editing:boolean;busy?:boolean;
 onChange:(field:string,value:string)=>void;
 /** Plain reasons a typed value can't be used, by field; they block Review. */
 errors?:Readonly<Record<string,string>>;
 onInvalid?:(field:string,error:string|null)=>void;
 /** The chain whose explorer the recipient addresses link to. */
 chain?:string|null;
 /** Plain names for recipient addresses, lowercase keys. */
 names?:Readonly<Record<string,string>>;
 onOpenOnchain?:()=>void;
}
/** The cards. Values come only from the interview. */
export function AgentRulesView({interview,values,editing,busy=false,onChange,errors={},onInvalid=()=>{},chain=null,names={},onOpenOnchain}:AgentRulesViewProps) {
 const shown=visibleFields(interview.fields,values);
 const byKey=new Map(shown.map(f=>[ruleKey(f.field),f]));
 const row=(def:RuleDef)=>{const f=byKey.get(def.key);return f?<RuleRow key={f.field} field={f} def={def} label={def.label} editing={editing} value={values[f.field]??''} error={errors[f.field]??null} disabled={busy} onChange={v=>onChange(f.field,v)} onInvalid={e=>onInvalid(f.field,e)}/>:null;};
 const card=(id:string)=>{const g=RULE_GROUPS.find(x=>x.id===id)!;const rows=g.rows.map(row).filter(Boolean);
  return rows.length?<Card as="section" className="v-rules-card" data-rules-card={id} aria-labelledby={`rules-${id}`}><CardHead id={`rules-${id}`} title={g.title}/>{g.note&&<p className="v-card-note">{g.note}</p>}<div className="v-rows">{rows}</div></Card>:null;};
 const perTarget=byKey.get(TRANSFER_KEYS[0]),perDay=byKey.get(TRANSFER_KEYS[1]);
 const list=recipients(perTarget?.baseline,perDay?.baseline);
 // Each setting once; a per-network row that only inherits the global one shows only while editing.
 const other=unplacedFields(shown).filter(f=>editing||!inheritsGlobal(f,values[f.field]));
 return <div className="v-rules-cards">
  <div className="v-pair">{card('spending')}{card('losses')}</div>
  <div className="v-pair">{card('asking')}<div className="v-stack">{card('pace')}{card('old-prices')}</div></div>
  {card('risk')}
  {(perTarget||perDay)&&<Card as="section" className="v-rules-card" data-rules-card="sending" aria-labelledby="rules-sending"><CardHead id="rules-sending" title="Sending tokens"/>
   <p className="v-card-note">Your agent can only send to these wallets, up to these amounts. Which tokens each wallet can receive is an {onOpenOnchain?<button type="button" className="v-link" onClick={onOpenOnchain}>on-chain limit</button>:'on-chain limit'}.</p>
   {editing?<div className="v-rows">{[perTarget,perDay].filter((f):f is Field=>!!f).map(f=><RuleRow key={f.field} field={f} label={ruleKey(f.field)==='caps.per_target'?'Most per transfer, by wallet':'Most per day, by wallet'} editing value={values[f.field]??''} disabled={busy} onChange={v=>onChange(f.field,v)}/>)}</div>
   :list.length?<div className="v-rows">{list.map(r=>{const name=names[r.address.toLowerCase()];return <div className="v-row" key={r.address} data-recipient={r.address}>
     <div className="v-row-who">{name&&<div>{name}</div>}<AddressLink chain={chain} value={r.address}/></div>
     <span className="v-row-v v-num">{recipientLine(r)}</span></div>;})}</div>
   :<p className="v-card-note v-empty">Your agent can’t send tokens to any wallet.</p>}
  </Card>}
  {other.length>0&&<Card as="section" className="v-rules-card" data-rules-card="other" aria-labelledby="rules-other"><CardHead id="rules-other" title="Other rules"/><div className="v-rows">{other.map(f=><RuleRow key={f.field} field={f} label={otherRuleLabel(f.field)} editing={editing} value={values[f.field]??''} disabled={busy} onChange={v=>onChange(f.field,v)}/>)}</div></Card>}
 </div>;
}

const prefill=(iv:Interview,merged=false)=>Object.fromEntries(iv.fields.map(f=>[f.field,prefillFrom(f,merged)]));
interface Proposed {proposal_id:string}
interface OwnerTargets {targets?:{label?:string|null;recipient?:string|null}[]}

/** The Agent rules tab: reads, edits in place, and hands the proposal to the existing review. */
export function AgentRules({editing,onEditDone,onProposed,safe,chain,onOpenOnchain,basedOn=null,children}:{
 editing:boolean;onEditDone:()=>void;
 /**
  * The agent's proposal still waiting for you. While editing, the rules are read from it (`based_on_proposal`),
  * your edits go on top, and one signature replaces it. Shown rules stay what is signed now until then.
  */
 basedOn?:string|null;
 /** Opens the existing mandate review for the new proposal. */
 onProposed:(id:string)=>void;
 /** The Safe whose recipient names and explorer the Sending tokens card uses. */
 safe?:string|null;chain?:string|null;onOpenOnchain?:()=>void;children?:ReactNode;
}) {
 const [interview,setInterview]=useState<Interview|null>(null),[failed,setFailed]=useState(false),[tick,setTick]=useState(0);
 const [values,setValues]=useState<Record<string,string>>({}),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 const [invalid,setInvalid]=useState<Record<string,string>>({});
 const [names,setNames]=useState<Record<string,string>>({});
 const generation=useRef(0);
 // Which proposal the shown interview was read from (null: what is signed now).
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
 useEffect(()=>{if(!safe)return;let alive=true;
  consoleCall<OwnerTargets>('list_owner_targets',{safe}).then(r=>{if(!alive)return;const out:Record<string,string>={};for(const t of Array.isArray(r?.targets)?r.targets:[])if(t?.recipient&&t.label)out[t.recipient.toLowerCase()]=t.label;setNames(out);}).catch(()=>{});
  return()=>{alive=false;};
 },[safe]);
 // Leaving edit mode without signing discards every edit.
 useEffect(()=>{if(!editing&&interview){setValues(prefill(interview));setError(null);setInvalid({});}},[editing]); // eslint-disable-line react-hooks/exhaustive-deps
 if(!interview)return failed?<Notice tone="error" action={<button type="button" className="v-btn" onClick={()=>setTick(t=>t+1)}>Try again</button>}>{mergeWith?'We couldn’t read your agent’s proposal just now. Nothing changed.':'We couldn’t read your rules just now.'}</Notice>:<p className="v-muted" role="status">Reading your rules…</p>;
 const changed=changedFields(interview.fields,values);
 const undecided=interview.fields.filter(f=>!(values[f.field]??'').trim()).length;
 // Only rows on screen can block: a row hidden by another answer is not submitted from a stale error.
 const onScreen=new Set(visibleFields(interview.fields,values).map(f=>f.field));
 // Orbit's own minimums are checked here too; a typing error on the same row wins.
 const tooLow=Object.fromEntries(interview.fields.filter(f=>onScreen.has(f.field)).flatMap(f=>{const e=belowMinimum(f,values[f.field]);return e?[[f.field,e]]:[];}));
 const errors={...tooLow,...invalid};
 const invalidShown=Object.keys(errors).filter(k=>onScreen.has(k));
 const blocked=invalidShown.length?'Fix the values marked in red first.':proposeBlockedReason({busy,proposed:false,hasBase:!!interview.base_fingerprint,undecided,changed:changed.length>0});
 const review=async()=>{
  if(busy||blocked||!interview.base_fingerprint)return;const current=generation.current;setBusy(true);setError(null);
  try{const r=await consoleCall<Proposed>('propose_global_mandate',{answers:values,expected_base:interview.base_fingerprint,...(readFor?{based_on_proposal:readFor}:{})});if(current!==generation.current)return;onProposed(r.proposal_id);}
  catch(e){if(current!==generation.current)return;if(readFor&&proposalGone(e)){setGone(readFor);return;}setError('Orbit couldn’t prepare these rules. Nothing changed. Check the values and try again.');}
  finally{if(current===generation.current)setBusy(false);}
 };
 return <>
  <AgentRulesView interview={interview} values={values} editing={editing} busy={busy} chain={chain} names={names} onOpenOnchain={onOpenOnchain} onChange={(field,value)=>setValues(v=>withFieldChange(v,field,value))}
   errors={errors} onInvalid={(field,e)=>setInvalid(old=>{const{[field]:_,...rest}=old;return e?{...rest,[field]:e}:rest;})}/>
  {children}
  {editing&&<>
   {gone&&!readFor&&<Notice>{PROPOSAL_GONE}</Notice>}
   {readFor&&<p className="v-muted v-small" data-based-on={readFor}>Your agent’s proposed rules are filled in and marked as changes. Your changes go on top, and one signature covers both.</p>}
   {error&&<Notice tone="error">{error}</Notice>}
   <Savebar message={busy?'Preparing your rules…':(changed.length||invalidShown.length)&&blocked?blocked:agentSavebarMessage(changed.length)}>
    <button type="button" className="v-btn" disabled={busy} onClick={onEditDone}>Discard</button>
    <button type="button" className="v-btn primary" disabled={busy||blocked!==null} onClick={()=>void review()}>Review and sign</button>
   </Savebar>
  </>}
 </>;
}
