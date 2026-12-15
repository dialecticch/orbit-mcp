import { setupPackageName } from './PackageSelection';
import {formatUnits} from 'viem';
import {DetailRows,EvidenceValue} from '../components/DetailRows';
import type {SetupArtifact,SetupEffectReview} from './setupIntegration';
import {fundingChainName} from './FundingDestination';
import {AddressText} from './Address';
import {gasEvery} from './gasEvery';
import {chainKey} from './timeline';
import {stepLabel,type LabelContext} from '../callLabels';
import {SettingsApproval} from '../components/SettingsApproval';

const hasNotes=(value:unknown)=>value!=null&&value!==''&&(Array.isArray(value)?value.length>0:typeof value==='object'?Object.keys(value).length>0:!!value);
/**
 * The setup review's label for a call: the one shared rule,
 * checked against this Safe, the module on record and the configured wallets.
 */
export function setupCallLabel(call:SetupEffectReview['calls'][number],ctx:LabelContext):{label:string;open?:boolean} {
 return stepLabel({to:call.to,sig:call.sig,args:call.args,summary:call.summary,protocol:call.protocol},ctx,{useSummary:false});
}

function permissionLabel(permission:NonNullable<SetupEffectReview['permissions']>[number],review:SetupEffectReview):string {
 const vars=permission.vars;
 const recipient=vars.to==='${config.operator_address}'?review.operator:vars.to==='${config.guardian_address}'?review.guardian:vars.to;
 if(permission.source==='package:dialectic/gas-top-up'&&permission.instruction_key==='gas-top-up'&&/^\d+$/.test(vars.amount??''))return `Fee top-up · ${formatUnits(BigInt(vars.amount),18)} native per call${/^[1-9]\d*$/.test(vars.min_interval??'')?`, at most once every ${gasEvery(Number(vars.min_interval))}`:''} → ${(recipient??'Recipient unavailable')}`;
 if(permission.source==='package:dialectic/erc20-transfers'&&permission.instruction_key==='transfer')return `Token transfer · Any amount per call · ${(vars.asset_address??'Token unavailable')} → ${(recipient??'Recipient unavailable')}`;
 return permission.description||permission.instruction_key;
}

type Call=SetupEffectReview['calls'][number];
const method=(call:Call)=>call.sig.split('(')[0];
const duration=(value:string)=>/^\d+$/.test(value)&&BigInt(value)%60n===0n?`${BigInt(value)/60n} minutes`:`${value} seconds`;
/** Where the protection wallet is kept, in the owner's words (one line of the setup review). */
export const GUARDIAN_KEPT_LABEL='Kept on';
export const GUARDIAN_KEPT_WORDS={this_computer:'This computer',another_device:'Another device'} as const;
function callRows(call:Call,kept?:'this_computer'|'another_device'|null):{label:string;value:string}[] {
 const [a,b,c,d,e]=call.args;
 switch(method(call)){
  case 'setFeedRoute':return [{label:'Asset',value:a},{label:'Price feed',value:b},{label:'Maximum price age',value:duration(c)},...(d&&!/^0x0{40}$/i.test(d)?[{label:'Conversion feed',value:d},{label:'Maximum conversion age',value:duration(e)}]:[])];
  case 'enableModule':return [{label:'Module',value:a}];
  case 'addOperator':return [{label:'Agent wallet',value:a}];
  case 'addGuardian':return [{label:'Protection wallet',value:a},...(kept?[{label:GUARDIAN_KEPT_LABEL,value:GUARDIAN_KEPT_WORDS[kept]}]:[])];
  case 'addRecipient':return [{label:'Recipient',value:b}];
  case 'setSwapperTargets':return [{label:'Router',value:b},...(c!==b?[{label:'Allowance recipient',value:c}]:[])];
  case 'setAllowedInstrRoot':return [{label:'Permissions',value:'The instruction permissions listed below'}];
  case 'setAccountingCurrency':return [{label:'Asset',value:a}];
  // The wait the owner chose.
  case 'setSwapCooldownDuration':case 'setInstrCooldownDuration':return /^\d+$/.test(a??'')?[{label:'Wait',value:duration(a)}]:[];
  default:return method(call).includes('LossBps')?[]:call.args.map((value,i)=>({label:`Parameter ${i+1}`,value}));
 }
}
export function hasDroppedRequirements(artifact:SetupArtifact):boolean{return hasNotes(artifact.body.requirements_dropped);}
/** Everything left out is a check the network didn't answer: preparing again can include it. Any other entry, or one
 *  without a code, is not a retry. */
export function onlyUnreadDropped(artifact:SetupArtifact):boolean{
 const drops=artifact.body.requirements_dropped as unknown;
 return Array.isArray(drops)&&drops.length>0&&drops.every(d=>(d as {code?:unknown}|null)?.code==='chain_did_not_answer');
}
/** What a batch leaves out, in owner words, from
 * each dropped requirement's typed `code`. The planner's prose (notes,
 * details, remedies) stays with the agent. */
export const OMISSION_COPY: Record<string, string> = {
  guardian_not_configured: "No protection wallet is included, so nothing can pause your agent automatically. You can add one later; it needs another signature from you.",
  not_the_safe_owners: "Some setup is someone else’s to do, so it isn’t in this approval.",
  chain_did_not_answer: "The network didn’t answer some checks, so some setup isn’t in this approval. Your agent can check again.",
};
export const OMISSION_GENERIC = "Some setup isn’t included in this approval. Ask your agent before approving.";
/** The owner lines for a batch's omissions: one per typed code, the local
 * swap-router notes by their own words, and one generic line for anything
 * else left out. */
export function omissionLines(omitted: unknown, dropped: unknown): string[] {
  const drops = Array.isArray(dropped) ? dropped : [];
  const lines = drops.map(d => OMISSION_COPY[(d as { code?: string })?.code ?? ""] ?? OMISSION_GENERIC);
  const notes = actionableNotes(omitted);
  let unexplained = Math.max(0, notes.length - drops.length);
  for (const note of notes) {
    if (typeof note === "string" && note.includes("LOCAL CONFIG")) { lines.push("Your agent must check the local swap-router configuration after approval."); unexplained--; }
    else if (typeof note === "string" && note.includes("router targets have NO")) { lines.push("Swap-router configuration could not be included. Ask your agent to resolve it."); unexplained--; }
  }
  if (unexplained > 0) lines.push(OMISSION_GENERIC);
  return [...new Set(lines)];
}
export function SetupOmissions({ omitted, dropped }: { omitted: unknown; dropped: unknown }) {
  const lines = omissionLines(omitted, dropped);
  if (!lines.length) return null;
  const blocking = Array.isArray(dropped) && dropped.length > 0;
  return <section role={blocking ? "alert" : "status"} data-omissions><h3>Not included in this approval</h3>{lines.map(line => <p key={line}>{line}</p>)}</section>;
}
/** Deduplicated calls are still included. Local configuration is not an owner transaction. */
function actionableNotes(value:unknown):unknown[] {
 const notes=Array.isArray(value)?value:hasNotes(value)?[value]:[];
 return notes.filter(note=>typeof note!=='string'||!(note.includes('folded into call #')&&note.includes('batch already holds the identical')));
}

/**
 * The Orbit module recorded in a saved review: the server wrote it,
 * from the same configuration as `effect_review.module`, into
 * `body.contracts.module` (an explorer link). Trusted only when the link for
 * the Safe names this review's own Safe; otherwise no module is on record.
 */
function recordedModule(artifact:SetupArtifact):string|null {
 const contracts=(artifact.body as {contracts?:{safe?:unknown;module?:unknown}}).contracts;
 const address=(url:unknown)=>typeof url==='string'?/\/address\/(0x[0-9a-fA-F]{40})(?:[#?/]|$)/.exec(url)?.[1]??null:null;
 const safe=address(contracts?.safe);
 return safe&&safe.toLowerCase()===artifact.identity.expected_safe.toLowerCase()?address(contracts?.module):null;
}

/** `settings` false: the page shows the settings this approval also approves itself, in plain view. */
export function SetupEffects({artifact,exportMode,settings=true}:{artifact:SetupArtifact;exportMode:boolean;settings?:boolean}) {
 const review=artifact.body.effect_review,id=artifact.identity;
 const ctx:LabelContext={safe:id.expected_safe,module:review?.module??recordedModule(artifact),operator:review?.operator,guardian:review?.guardian};
 // One label per call, computed once; a call that could
 // not be checked goes to "Other changes", never under a friendly heading.
 const labelled=(review?.calls??[]).map(call=>({call,label:setupCallLabel(call,ctx)}));
 const groupOf=({call,label}:{call:Call;label:{open?:boolean}})=>{if(label.open)return 'Other changes';const m=method(call);return m==='setFeedRoute'?'Asset price feeds':m==='addRecipient'?'Bridge recipients':m.includes('LossBps')?'Loss limits':'Access and configuration';};
 return <div className="setup-effect-review">
  <dl className="readable-details"><div><dt>Network</dt><dd>{fundingChainName(chainKey(id.expected_chain_id)??String(id.expected_chain_id))}</dd></div><div><dt>Approval route</dt><dd>{exportMode?'Owner export · Safe Transaction Builder':'Safe app proposal · Approval key signatures required'}</dd></div>{review&&<div><dt>Selected packages</dt><dd>{review.packages.map(p=><div key={p.id}>{setupPackageName(p.id,p.name)} · {p.version}</div>)}</dd></div>}</dl>
  {review?<>{['Access and configuration','Asset price feeds','Bridge recipients','Loss limits','Other changes'].map(group=>{
   const entries=labelled.filter(entry=>groupOf(entry)===group),calls=entries.map(entry=>entry.call);
   return calls.length>0&&<section key={group}><h3>{group}</h3><ul className="setup-effect-list">{entries.map(({call,label},i)=>{const rows=callRows(call,method(call)==='addGuardian'&&review.guardian&&call.args[0]?.toLowerCase()===review.guardian.toLowerCase()?review.guardian_kept:null);return <li key={i}><strong>{label.label}</strong>{label.open&&<DetailRows rows={[{label:'Target',value:call.to},{label:'Function',value:call.sig},{label:'Arguments',value:call.args.join(', ')}]}/>}{!label.open&&rows.length>0&&<DetailRows rows={rows.map(row=>({...row,value:<AddressText text={row.value} chain={method(call)==='addRecipient'?Number(call.args[0]):id.expected_chain_id}/>}))}/>}</li>;})}</ul></section>;
  })}{review.permissions===null&&<p role="status">Instruction permission details are unavailable for this saved root.</p>}{!!review.permissions?.length&&<section><h3>Instruction permissions</h3><ul className="setup-effect-list">{review.permissions.map(p=><li key={p.position_id}><strong><AddressText text={permissionLabel(p,review)} chain={id.expected_chain_id}/></strong>{!['package:dialectic/gas-top-up','package:dialectic/erc20-transfers'].includes(p.source)&&<DetailRows rows={Object.entries(p.vars).filter(([key])=>key!=='label').map(([label,value])=>({label:label==='amount'?'Amount (base units)':label.replace(/_/g,' '),value:<AddressText text={value} chain={id.expected_chain_id}/>}))}/>}</li>)}</ul></section>}</>:<><p className="wz-small">Review these configuration changes with your agent before approving.</p><EvidenceValue value={artifact.body.calls}/></>}
  {artifact.body.review&&<section><h3>{artifact.body.review.section}</h3><dl className="readable-details">{artifact.body.review.rows.map((row,i)=><div key={i}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}</dl></section>}
  {settings&&<SettingsApproval value={artifact.body.settings_review} chain={id.expected_chain_id}/>}
  <SetupOmissions omitted={artifact.body.omitted} dropped={artifact.body.requirements_dropped}/>
 </div>;
}
