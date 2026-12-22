import {Address} from '../wizard/Address';
import {WalletAddress} from './OwnerShell';
import {WaitSelect,isWaitChoice} from '../components/WaitChoice';
import {chainName,NETWORK_IDS} from './ChainIcon';
import {Trouble} from '../wizard/Trouble';
import {useEffect,useRef,useState} from 'react';
import {encodeFunctionData,parseAbi} from 'viem';
import {getModuleSettings,moduleSettingsAction,type ModuleState,type ModuleSnapshot} from '../api';
import type {SafeScope} from './ownerNavigation';
import {sameScope} from './ownerNavigation';
import {ScopedOperation} from './scopedOperation';
import './onchainControls.css';

import {Glyph} from '../components/Glyph';
// Exact projections of owner/module_settings.rs and its controls module.
export type ControlKey='position_increase_loss_bps'|'position_decrease_loss_bps'|'swap_loss_bps'|'instruction_cooldown_seconds'|'swap_cooldown_seconds'|'bridge_cooldown_seconds';
export interface ControlRecipient {destination_chain_id:string;recipient:string}
export interface ControlSelection {tokens?:string[];swapper_ids?:number[];bridge_ids?:number[];bridge_recipients?:ControlRecipient[]}
export type ControlEdit={kind:'set_control';field:ControlKey;value:string}|{kind:'set_bridge_loss';id:number;bps:number}|({kind:'set_bridge_recipient';allowed:boolean}&ControlRecipient);
export type ControlState=ModuleState&{module_code_hash:string;owners:string[];threshold:string;controls?:{values:Partial<Record<ControlKey,string|null>>;bridge_loss_bps:Record<string,string|null>;bridge_recipients:(ControlRecipient&{allowed:boolean|null})[]}|null};
export type ControlSnapshot=Omit<ModuleSnapshot,'state'>&{state:ControlState};
export interface ControlReview {id:string;created_at:number;edit:ControlEdit;selection:ControlSelection;before:ControlSnapshot;after:ControlState;warnings:string[];affected_known_tokens:string[]}
interface ControlOverview {machine:string;safe_url?:string|null;snapshot:ControlSnapshot|null;snapshot_error:string|null;reviews:ControlReview[]}
export interface ControlExport {review_id:string;status:string;tx_builder_json:{chainId:string;meta:{createdFromSafeAddress:string};transactions:{to:string;value:string;data:string}[]}}
export interface ControlObservation {review_id:string;status:'observed_active'|'awaiting_owner_execution'|'changed_since_review'|'cancelled';current:ControlSnapshot}
/** Combined checkout must persist the exact edit/base/review in this scope; never flatten it into a label. */
export interface ControlCheckoutHandoff {scope:SafeScope;review:ControlReview}
export interface ControlCheckout {pending:ControlCheckoutHandoff[];stage:(change:ControlCheckoutHandoff)=>Promise<void>;open:()=>void}
const fields:{key:ControlKey;label:string;group:'loss'|'cooldown';help:string;setter:string}[]=[
 {key:'position_increase_loss_bps',label:'Max loss when increasing a position',group:'loss',help:'The most value a single position increase may lose when your wallet is in restricted mode.',setter:'setMaxPositionIncreaseLossBps(uint256)'},
 {key:'position_decrease_loss_bps',label:'Max loss when decreasing a position',group:'loss',help:'The most value a single position decrease may lose when your wallet is in restricted mode.',setter:'setMaxPositionDecreaseLossBps(uint256)'},
 {key:'swap_loss_bps',label:'Max loss on a swap',group:'loss',help:'The most value a guarded swap may lose when your wallet is in restricted mode.',setter:'setMaxSwapLossBps(uint256)'},
 {key:'instruction_cooldown_seconds',label:'Wait between repeated instructions',group:'cooldown',help:'How long your wallet waits before the same instruction may run again, when it is in restricted mode.',setter:'setInstrCooldownDuration(uint256)'},
 {key:'swap_cooldown_seconds',label:'Wait between swaps',group:'cooldown',help:'How long your wallet waits between guarded swaps, when it is in restricted mode.',setter:'setSwapCooldownDuration(uint256)'},
 {key:'bridge_cooldown_seconds',label:'Wait between bridge transfers',group:'cooldown',help:'How long your wallet waits between guarded transfers through the same bridge, when it is in restricted mode.',setter:'setBridgeCooldownDuration(uint256)'},
];
const address=(value:string)=>/^0x[0-9a-f]{40}$/i.test(value)&&!/^0x0{40}$/i.test(value);
export const WAIT_ONLY='Choose 30 seconds, 2, 10 or 30 minutes.';
export function controlInteger(value:string,bps=false):string {
 if(!/^(0|[1-9][0-9]*)$/.test(value)||value.length>78||BigInt(value)>(bps?10000n:(1n<<256n)-1n))throw new Error(bps?'Enter a whole number from 0 to 10,000 basis points.':'Enter a whole number, with no leading zeros.');
 return value;
}
export function validateControlEdit(edit:ControlEdit):void {
 if(edit.kind==='set_control'){if(!fields.some(f=>f.key===edit.field))throw new Error('Unsupported control.');controlInteger(edit.value,edit.field.endsWith('_bps'));if(edit.field.endsWith('_cooldown_seconds')&&!isWaitChoice(edit.value))throw new Error(WAIT_ONLY);}
 else if(edit.kind==='set_bridge_loss'){if(!Number.isInteger(edit.id)||edit.id<0||edit.id>65535)throw new Error('Bridge ID must be 0 through 65535.');controlInteger(String(edit.bps),true);}
 else if(edit.kind==='set_bridge_recipient'){if(controlInteger(edit.destination_chain_id)==='0'||!address(edit.recipient)||typeof edit.allowed!=='boolean')throw new Error('Use an exact nonzero destination chain and recipient address.');}
 else throw new Error('Unsupported on-chain change.');
}
export function snapshotMatches(snapshot:ControlSnapshot,scope:SafeScope,module?:string):boolean {
 return snapshot.machine===scope.safe&&snapshot.chain===scope.chain&&snapshot.chain_id===scope.chainId&&snapshot.safe.toLowerCase()===scope.address.toLowerCase()&&address(snapshot.module)&&(!module||snapshot.module.toLowerCase()===module.toLowerCase());
}
function requireSnapshot(snapshot:ControlSnapshot,scope:SafeScope,module?:string):ControlSnapshot {
 if(!snapshotMatches(snapshot,scope,module)||!Number.isSafeInteger(snapshot.block)||snapshot.block<0)throw new Error('The on-chain snapshot belongs to another wallet or chain. Refresh the selected context.');return snapshot;
}
function ordered(value:unknown):unknown {if(Array.isArray(value))return value.map(ordered);if(value&&typeof value==='object')return Object.fromEntries(Object.entries(value).sort(([a],[b])=>a.localeCompare(b)).map(([key,v])=>[key,ordered(v)]));return value;}
const equal=(a:unknown,b:unknown)=>JSON.stringify(ordered(a))===JSON.stringify(ordered(b));
export function controlValue(edit:ControlEdit,state:ControlState):string|boolean|null {
 const c=state.controls;if(!c)return null;
 if(edit.kind==='set_control')return c.values[edit.field]??null;
 if(edit.kind==='set_bridge_loss')return c.bridge_loss_bps[edit.id]??null;
 return c.bridge_recipients.find(r=>r.destination_chain_id===edit.destination_chain_id&&r.recipient.toLowerCase()===edit.recipient.toLowerCase())?.allowed??null;
}
export function expectedControlState(base:ControlState,edit:ControlEdit):ControlState {
 validateControlEdit(edit);if(controlValue(edit,base)===null)throw new Error('Read the current control or exact recipient before editing. Unknown is not zero.');
 const next=structuredClone(base),c=next.controls!;
 if(edit.kind==='set_control')c.values[edit.field]=edit.value;
 else if(edit.kind==='set_bridge_loss')c.bridge_loss_bps[edit.id]=String(edit.bps);
 else c.bridge_recipients.find(r=>r.destination_chain_id===edit.destination_chain_id&&r.recipient.toLowerCase()===edit.recipient.toLowerCase())!.allowed=edit.allowed;
 if(equal(next,base))throw new Error('This value is already active. No change is needed.');return next;
}
export function validateControlReview(review:ControlReview,scope:SafeScope,expected?:{base:ControlSnapshot;edit:ControlEdit}):ControlReview {
 requireSnapshot(review.before,scope,expected?.base.module);
 if(!/^[0-9a-f]{64}$/i.test(review.id)&&!/^0x[0-9a-f]{64}$/i.test(review.id))throw new Error('The saved review reference is invalid.');
 if(expected&&(!equal(review.edit,expected.edit)||!equal(review.before.state,expected.base.state)||review.before.block<expected.base.block))throw new Error('The control or baseline changed. Refresh and review again.');
 if(!equal(expectedControlState(review.before.state,review.edit),review.after))throw new Error('The returned review contains different or additional configuration changes.');return review;
}
export function controlSelection(snapshot:ControlSnapshot):ControlSelection {return {tokens:Object.keys(snapshot.state.feeds),swapper_ids:Object.keys(snapshot.state.swappers).map(Number),bridge_ids:Object.keys(snapshot.state.controls?.bridge_loss_bps??{}).map(Number),bridge_recipients:(snapshot.state.controls?.bridge_recipients??[]).map(({destination_chain_id,recipient})=>({destination_chain_id,recipient}))};}
export async function inspectControls(scope:SafeScope,base:ControlSnapshot,selection:ControlSelection,valid=()=>true):Promise<ControlSnapshot> {
 requireSnapshot(base,scope);const next=await moduleSettingsAction<ControlSnapshot>(scope.safe,{action:'inspect',selection});if(!valid())throw new Error('The selected context changed.');return requireSnapshot(next,scope,base.module);
}
export async function prepareControl(scope:SafeScope,base:ControlSnapshot,edit:ControlEdit,valid=()=>true):Promise<ControlReview> {
 requireSnapshot(base,scope);expectedControlState(base.state,edit);if(!valid())throw new Error('The selected context changed.');
 const review=await moduleSettingsAction<ControlReview>(scope.safe,{action:'prepare',edit,selection:controlSelection(base),expected_base:base});
 if(!valid())throw new Error('The selected context changed.');return validateControlReview(review,scope,{base,edit});
}
const controlAbi=parseAbi([
 'function setMaxPositionIncreaseLossBps(uint256)', 'function setMaxPositionDecreaseLossBps(uint256)',
 'function setMaxSwapLossBps(uint256)', 'function setInstrCooldownDuration(uint256)',
 'function setSwapCooldownDuration(uint256)', 'function setBridgeCooldownDuration(uint256)',
 'function setMaxBridgeLossBps(uint16,uint256)', 'function addRecipient(uint256,address)', 'function removeRecipient(uint256,address)',
]);
const setterNames={position_increase_loss_bps:'setMaxPositionIncreaseLossBps',position_decrease_loss_bps:'setMaxPositionDecreaseLossBps',swap_loss_bps:'setMaxSwapLossBps',instruction_cooldown_seconds:'setInstrCooldownDuration',swap_cooldown_seconds:'setSwapCooldownDuration',bridge_cooldown_seconds:'setBridgeCooldownDuration'} as const;
export function controlCalldata(edit:ControlEdit):string {
 validateControlEdit(edit);
 if(edit.kind==='set_control')return encodeFunctionData({abi:controlAbi,functionName:setterNames[edit.field],args:[BigInt(edit.value)]});
 if(edit.kind==='set_bridge_loss')return encodeFunctionData({abi:controlAbi,functionName:'setMaxBridgeLossBps',args:[edit.id,BigInt(edit.bps)]});
 return encodeFunctionData({abi:controlAbi,functionName:edit.allowed?'addRecipient':'removeRecipient',args:[BigInt(edit.destination_chain_id),edit.recipient as `0x${string}`]});
}
export function validateControlExport(result:ControlExport,review:ControlReview,scope:SafeScope):ControlExport {
 validateControlReview(review,scope);const batch=result.tx_builder_json,tx=batch?.transactions?.[0];
 if(result.review_id!==review.id||result.status!=='simulated_awaiting_owner_execution'||batch.chainId!==String(scope.chainId)||batch.meta.createdFromSafeAddress.toLowerCase()!==scope.address.toLowerCase()||batch.transactions.length!==1||!tx||tx.to.toLowerCase()!==review.before.module.toLowerCase()||tx.value!=='0'||tx.data.toLowerCase()!==controlCalldata(review.edit).toLowerCase())throw new Error('The simulated export does not match this exact reviewed control.');return result;
}
export function validateControlObservation(result:ControlObservation,review:ControlReview,scope:SafeScope):ControlObservation {
 validateControlReview(review,scope);requireSnapshot(result.current,scope,review.before.module);
 if(result.review_id!==review.id||!['observed_active','awaiting_owner_execution','changed_since_review','cancelled'].includes(result.status))throw new Error('The observation belongs to another review.');
 if(result.status==='observed_active'&&!equal(result.current.state,review.after)||result.status==='awaiting_owner_execution'&&!equal(result.current.state,review.before.state))throw new Error('The reported active configuration does not match the observation.');return result;
}
function label(edit:ControlEdit):string{return edit.kind==='set_control'?fields.find(f=>f.key===edit.field)!.label:edit.kind==='set_bridge_loss'?`Bridge ${edit.id} max loss`:`Bridge recipient · ${chainName(edit.destination_chain_id)}`;}
export function displayControl(edit:ControlEdit,state:ControlState):string {
 return displayControlValue(edit,controlValue(edit,state));
}
function displayControlValue(edit:ControlEdit,value:unknown):string {
 if(value===null)return 'Unavailable';if(typeof value==='boolean')return edit.kind==='set_bridge_recipient'?(value?'Allowed':'Not allowed'):'Unavailable';
 if(typeof value!=='string')return 'Unavailable';
 try{controlInteger(value,edit.kind==='set_bridge_loss'||edit.kind==='set_control'&&edit.field.endsWith('_bps'));}catch{return 'Unavailable';}
 if(edit.kind==='set_control'&&!edit.field.endsWith('_bps'))return `${value} s${value==='0'?' · no wait':''}`;
 const n=BigInt(value);return `${n/100n}${n%100n?'.'+String(n%100n).padStart(2,'0').replace(/0$/,''):''} %`;
}
/** Plain names for the addresses a review's rows are keyed by (the server's `labels`; lowercase keys). */
export type AddressNames=Readonly<Record<string,string>>;
const knownName=(a:string,names?:AddressNames)=>{const key=a.toLowerCase();return names&&Object.prototype.hasOwnProperty.call(names,key)&&typeof names[key]==='string'&&names[key]?names[key]:null;};
// Addresses in full: a shortened one compares equal to any address sharing its ends.
const tokenName=(a:string,names?:AddressNames)=>knownName(a,names)??`token ${a}`;
const priceSource=(value:unknown)=>typeof value!=='string'||!/^0x[0-9a-fA-F]{40}$/.test(value)?'Unavailable':/^0x0{40}$/i.test(value)?'None':'Set';
/** 432000 → "5 days"; the largest whole unit, else seconds. */
export function plainDuration(seconds:string):string {
 const n=BigInt(seconds);
 for(const [unit,size] of [['day',86400n],['hour',3600n],['minute',60n]] as const)if(n>0n&&n%size===0n){const k=n/size;return `${k} ${unit}${k===1n?'':'s'}`;}
 return `${seconds} seconds`;
}
/** Display the exact typed snapshot paths emitted by checkout_review::changes. A price row is named by its token, never by a full address.
 * `side`: an unregistered route on the before side never existed, so it reads "Not configured"; only a requested one reads "Removed". */
export type ReviewSide='before'|'requested';
export function reviewedControlValue(field:string,value:unknown,names?:AddressNames,side:ReviewSide='requested'):{label:string;value:string}|null {
 const unregistered=side==='before'?'Not configured':'Removed';
 const control=fields.find(f=>field===`controls.values.${f.key}`);
 if(control)return {label:control.label,value:displayControlValue({kind:'set_control',field:control.key,value:''},value)};
 const bridge=/^controls\.bridge_loss_bps\.(0|[1-9][0-9]{0,4})$/.exec(field);
 if(bridge&&Number(bridge[1])<=65535){const edit:ControlEdit={kind:'set_bridge_loss',id:Number(bridge[1]),bps:0};return {label:label(edit),value:displayControlValue(edit,value)};}
 const feed=/^feeds\.(0x[0-9a-fA-F]{40})\.(registered|first|second)$/.exec(field);
 if(feed){const who=tokenName(feed[1],names);return feed[2]==='registered'?{label:`Price for ${who}`,value:value===true?'Registered':value===false?unregistered:'Unavailable'}:{label:`Price source ${feed[2]==='first'?'1':'2'} for ${who}`,value:priceSource(value)};}
 const route=/^feeds\.(0x[0-9a-fA-F]{40})$/.exec(field);
 if(route){const r=value as {registered?:unknown;first?:unknown;second?:unknown}|null;return {label:`Price for ${tokenName(route[1],names)}`,value:r===null?'Not configured':r&&typeof r.registered==='boolean'&&typeof r.first==='string'&&typeof r.second==='string'?(r.registered?'Registered':unregistered):'Unavailable'};}
 const threshold=/^feed_thresholds_seconds\.(0x[0-9a-fA-F]{40})$/.exec(field);
 if(threshold)return {label:`Price age limit for ${knownName(threshold[1],names)??`price source ${threshold[1]}`}`,value:typeof value==='string'&&/^[0-9]+$/.test(value)?plainDuration(value):value===null?'Not configured':'Unavailable'};
 return null;
}
function saveBatch(value:unknown,id:string){const url=URL.createObjectURL(new Blob([JSON.stringify(value,null,2)],{type:'application/json'})),a=document.createElement('a');a.href=url;a.download=`module-controls-${id}.json`;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);}
const isControl=(r:ControlReview)=>['set_control','set_bridge_loss','set_bridge_recipient'].includes(r.edit.kind);

export function OnchainControlsPanel({scope,checkout}:{scope:SafeScope;checkout?:ControlCheckout}) {
 // A keyed child resets all drafts, observed values and operation locks on a Safe switch.
 return <ControlsSession key={`${scope.safe}:${scope.chainId}:${scope.address.toLowerCase()}`} scope={scope} checkout={checkout}/>;
}
function ControlsSession({scope,checkout}:{scope:SafeScope;checkout?:ControlCheckout}) {
 const [snapshot,setSnapshot]=useState<ControlSnapshot|null>(null),[reviews,setReviews]=useState<ControlReview[]>([]),[safeUrl,setSafeUrl]=useState<string|null>(null),[error,setError]=useState<string|null>(null),[refresh,setRefresh]=useState(0),[busy,setBusy]=useState(false),[loading,setLoading]=useState(true),[review,setReview]=useState<ControlReview|null>(null);
 const operations=useRef(new ScopedOperation()).current;operations.select(`${scope.safe}:${scope.chainId}:${scope.address}`);useEffect(()=>()=>operations.invalidate(),[operations]);
 useEffect(()=>{let alive=true;setLoading(true);setSnapshot(null);setError(null);setReviews([]);setSafeUrl(null);
  getModuleSettings(scope.safe).then(raw=>{if(!alive)return;const data=raw as unknown as ControlOverview;if(data.machine!==scope.safe)throw new Error('These on-chain limits belong to another wallet.');
   if(!data.snapshot||data.snapshot_error)throw new Error(data.snapshot_error??'The current on-chain limits are unavailable.');const fresh=requireSnapshot(data.snapshot,scope);setSnapshot(fresh);setSafeUrl(data.safe_url??null);
   setReviews(data.reviews.filter(isControl).filter(r=>{try{validateControlReview(r,scope);return r.before.module.toLowerCase()===fresh.module.toLowerCase();}catch{return false;}}));
  }).catch(e=>{if(alive)setError((e as Error).message);}).finally(()=>{if(alive)setLoading(false);});return()=>{alive=false;};
 },[scope.safe,scope.chain,scope.chainId,scope.address,refresh]);
 const run=async(task:(valid:()=>boolean)=>Promise<void>)=>{const ticket=operations.begin();if(!ticket)return false;setBusy(true);setError(null);try{await task(()=>operations.valid(ticket));return operations.valid(ticket);}catch(e){if(operations.valid(ticket))setError((e as Error).message);return false;}finally{if(operations.finish(ticket))setBusy(false);}};
 const stage=(edit:ControlEdit)=>run(async valid=>{
  if(!snapshot)throw new Error('Read the current controls before editing.');let base=snapshot;
  if(edit.kind==='set_bridge_recipient'){
   const selection=controlSelection(base);selection.bridge_recipients=[...(selection.bridge_recipients??[]).filter(r=>!(r.destination_chain_id===edit.destination_chain_id&&r.recipient.toLowerCase()===edit.recipient.toLowerCase())),{destination_chain_id:edit.destination_chain_id,recipient:edit.recipient}];
   base=await inspectControls(scope,base,selection,valid);if(!valid())return;
  }
  const prepared=await prepareControl(scope,base,edit,valid);if(!valid())return;setSnapshot(base);
  if(checkout){await checkout.stage({scope,review:prepared});if(!valid())return;}
  else setReview(prepared);
  setReviews(old=>[prepared,...old.filter(r=>r.id!==prepared.id)]);
 });
 const inspectBridge=(id:number)=>run(async valid=>{if(!snapshot)return;const selection=controlSelection(snapshot);selection.bridge_ids=[...new Set([...(selection.bridge_ids??[]),id])];const fresh=await inspectControls(scope,snapshot,selection,valid);if(valid())setSnapshot(fresh);});
 const pending=checkout?.pending.filter(p=>sameScope(p.scope,scope)&&snapshotMatches(p.review.before,scope,snapshot?.module)).map(p=>p.review)??[];
 return <div className="onchain-panel"><div className="pr-head"><h3>Safety limits enforced on-chain.</h3><button disabled={busy||loading} onClick={()=>{setReview(null);setRefresh(v=>v+1);}}>Refresh</button></div>
  <p className="small muted">You approve every change here.</p>{error&&<Trouble sentence="Couldn’t read the on-chain controls." primary={{label:"Refresh",onClick:()=>{setReview(null);setRefresh(v=>v+1);}}}/>}{loading&&<p role="status">Reading the limits…</p>}{busy&&<p role="status">Preparing your change…</p>}
  {snapshot&&<ControlFields key={`${snapshot.machine}:${snapshot.module}:${snapshot.block}`} snapshot={snapshot} pending={pending} disabled={busy||loading} onStage={stage} onInspectBridge={inspectBridge}/>}
  {checkout&&pending.length>0&&<button disabled={busy} onClick={checkout.open}>Review pending changes ({pending.length})</button>}
  {review&&!checkout&&<ControlReviewPanel key={review.id} scope={scope} review={review} safeUrl={safeUrl} onObserved={current=>{setSnapshot(current);}}/>}
  {!checkout&&reviews.length>0&&<details className="onchain-saved"><summary>Drafts ({reviews.length})</summary>{reviews.map(r=><button key={r.id} disabled={busy} onClick={()=>setReview(r)}>{label(r.edit)} · {new Date(r.created_at*1000).toLocaleString()}</button>)}</details>}
 </div>;
}
export function ControlFields({snapshot,pending=[],disabled=false,onStage,onInspectBridge}:{snapshot:ControlSnapshot;pending?:ControlReview[];disabled?:boolean;onStage:(edit:ControlEdit)=>Promise<boolean>;onInspectBridge:(id:number)=>Promise<boolean>}) {
 const [editing,setEditing]=useState<ControlEdit|null>(null),[value,setValue]=useState(''),[error,setError]=useState<string|null>(null),[adding,setAdding]=useState(false),[destination,setDestination]=useState(''),[recipient,setRecipient]=useState(''),[bridgeId,setBridgeId]=useState('');
 const current=snapshot.state.controls;
 const rows=[...fields.map(f=>({edit:{kind:'set_control',field:f.key,value:current?.values[f.key]??''} as ControlEdit,...f})),...Object.entries(current?.bridge_loss_bps??{}).map(([id,value])=>({edit:{kind:'set_bridge_loss',id:Number(id),bps:Number(value??0)} as ControlEdit,key:`bridge:${id}`,label:`Bridge ${id} max loss`,group:'loss',help:'The most value a guarded transfer through this bridge may lose. This does not make a route available.'}))];
 const submit=async(edit:ControlEdit)=>{try{validateControlEdit(edit);setError(null);if(await onStage(edit)){setEditing(null);setAdding(false);}}catch(e){setError((e as Error).message);}};
 return <fieldset disabled={disabled} className="onchain-fieldset onchain-controls"><dl className="readable-details"><div><dt>Wallet</dt><dd><WalletAddress value={snapshot.safe} chain={snapshot.chain}/></dd></div><div><dt>Module</dt><dd><Address value={snapshot.module} label="Module" chain={snapshot.chain}/></dd></div><div><dt>Read on {chainName(snapshot.chain)}</dt><dd>Block {snapshot.block}</dd></div></dl>
  {(['loss','cooldown'] as const).map(group=><section key={group}><h4>{group==='loss'?'Loss limits':'Waiting times'}</h4>{rows.filter(row=>row.group===group).map(row=>{
   const active=controlValue(row.edit,snapshot.state),isEditing=editing&&label(editing)===row.label,draft=pending.find(p=>label(p.edit)===row.label);
   return <div className="mandate-field-row" key={row.key}><div className="mandate-field-value"><strong>{row.label}</strong><span>{displayControl(row.edit,snapshot.state)}</span>{unboundedNote(row.key,active)&&<p className="small" role="note">{unboundedNote(row.key,active)}</p>}{draft&&<span className="small">Pending: {displayControl(draft.edit,draft.after)}</span>}
    {isEditing?<div className="mandate-field-editor">{group==='cooldown'?<WaitSelect wire={value} current={String(active??'')} label={row.label} onChange={n=>{setValue(n.wire);setError(null);}}/>:<input aria-label={row.label} aria-describedby={`control-help-${row.key}`} inputMode="numeric" value={value} onChange={e=>{setValue(e.target.value);setError(null);}}/>}<p id={`control-help-${row.key}`} className="small muted">{row.help} {group==='loss'?'Enter basis points: 100 bps = 1 %.':'Choose 30 seconds, 2, 10 or 30 minutes.'}</p><div className="actions"><button onClick={()=>{try{const raw=controlInteger(value,group==='loss');void submit(row.edit.kind==='set_control'?{...row.edit,value:raw}:{kind:'set_bridge_loss',id:(row.edit as Extract<ControlEdit,{kind:'set_bridge_loss'}>).id,bps:Number(raw)});}catch(e){setError((e as Error).message);}}}>Add change</button><button onClick={()=>{setEditing(null);setError(null);}}>Cancel</button></div></div>:<p className="small muted">{active===null?'This control could not be read on-chain.':row.help}</p>}
   </div>{!isEditing&&<button disabled={active===null||displayControl(row.edit,snapshot.state)==='Unavailable'} aria-label={`Edit ${row.label.toLowerCase()}`} onClick={()=>{setEditing(row.edit);setValue(String(draft?controlValue(draft.edit,draft.after):active));setError(null);}}>Edit</button>}</div>;
  })}{group==='loss'&&<div className="onchain-inspect"><label>Bridge ID<input aria-label="Bridge ID" inputMode="numeric" value={bridgeId} onChange={e=>setBridgeId(e.target.value)}/></label><button onClick={()=>{try{controlInteger(bridgeId);if(BigInt(bridgeId)>65535n)throw new Error('Bridge ID must be 0 through 65535.');setError(null);void onInspectBridge(Number(bridgeId));}catch(e){setError((e as Error).message);}}}>Inspect bridge</button></div>}</section>)}
  <section><h4>Bridge recipients</h4><p className="small muted">A recipient is allowed only for its stated destination chain. This does not enable a bridge route.</p>{current?.bridge_recipients.map(r=>{const edit:ControlEdit={kind:'set_bridge_recipient',destination_chain_id:r.destination_chain_id,recipient:r.recipient,allowed:!r.allowed};return <div className="mandate-field-row" key={`${r.destination_chain_id}:${r.recipient}`}><div className="mandate-field-value"><strong>Destination: {chainName(r.destination_chain_id)}</strong><Address value={r.recipient} label="Recipient"/><span>{r.allowed===null?'Status unavailable':r.allowed?'Allowed':'Not allowed'}</span>{pending.some(p=>p.edit.kind==='set_bridge_recipient'&&p.edit.destination_chain_id===r.destination_chain_id&&p.edit.recipient.toLowerCase()===r.recipient.toLowerCase())&&<span className="small">Change pending</span>}</div><button disabled={r.allowed===null} onClick={()=>void submit(edit)}>{r.allowed?'Remove':'Allow'}</button></div>;})}<p className="small muted">Only configured and explicitly inspected bridge recipients are included.</p>
   {adding?<div className="mandate-field-editor"><label>Destination network<select aria-label="Destination network" value={destination} onChange={e=>setDestination(e.target.value)}><option value="">Choose network</option>{NETWORK_IDS.filter(id=>chainName(id)!==chainName(snapshot.chain)).map(id=><option key={id} value={id}>{chainName(id)}</option>)}</select></label><label>Recipient address<input aria-label="Bridge recipient address" value={recipient} onChange={e=>setRecipient(e.target.value)}/></label><div className="actions"><button onClick={()=>void submit({kind:'set_bridge_recipient',destination_chain_id:destination,recipient,allowed:true})}>Add change</button><button onClick={()=>{setAdding(false);setError(null);}}>Cancel</button></div></div>:<button onClick={()=>{setAdding(true);setError(null);}}>Add bridge recipient</button>}
  </section>{error&&<Trouble sentence="That value can’t be saved as written." primary={{label:"Edit",onClick:()=>setError(null)}}/>}<p className="small muted">Active values stay in force until a current on-chain check observes the reviewed configuration.</p>
 </fieldset>;
}
/** A position loss limit of 100% (10,000 bps) or more does not limit losses. */
export function unboundedNote(key:string,active:string|boolean|null):string|null {
 const which=key==='position_increase_loss_bps'?'deposits':key==='position_decrease_loss_bps'?'withdrawals':null;
 if(!which||typeof active!=='string'||!/^[0-9]+$/.test(active)||BigInt(active)<10000n)return null;
 return `Your loss limit for ${which} is 100% or more, so your wallet doesn't limit losses on it.`;
}
export function ControlReviewPanel({scope,review,safeUrl,onObserved}:{scope:SafeScope;review:ControlReview;safeUrl?:string|null;onObserved:(snapshot:ControlSnapshot)=>void}) {
 const operations=useRef(new ScopedOperation()).current;operations.select(`${scope.safe}:${scope.chainId}:${scope.address}:${review.id}`);useEffect(()=>()=>operations.invalidate(),[operations]);
 const [busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null),[outcome,setOutcome]=useState<string|null>(null);
 let bound=true;try{validateControlReview(review,scope);}catch{bound=false;}
 const act=async(action:'export'|'confirm'|'cancel')=>{
  if(!bound||action==='export'&&outcome==='cancelled')return;const ticket=operations.begin();if(!ticket)return;setBusy(true);setError(null);
  try{const result=await moduleSettingsAction<ControlExport|ControlObservation|{review_id:string;status:string}>(scope.safe,{action,review_id:review.id});if(!operations.valid(ticket))return;
   if(action==='export'){const exported=validateControlExport(result as ControlExport,review,scope);saveBatch(exported.tx_builder_json,review.id);setOutcome('exported');}
   else if(action==='confirm'){const observation=validateControlObservation(result as ControlObservation,review,scope);setOutcome(observation.status);onObserved(observation.current);}
   else{if(result.review_id!==review.id||result.status!=='cancelled')throw new Error('The draft cancellation was not confirmed for this review.');setOutcome('cancelled');}
  }catch(e){if(operations.valid(ticket))setError((e as Error).message);}finally{if(operations.finish(ticket))setBusy(false);}
 };
 const link=(()=>{try{const url=new URL(safeUrl??'');return url.protocol==='https:'?url.href:null;}catch{return null;}})();
 return <section className="module-controls-review"><h3>Review on-chain change</h3><p>{bound?label(review.edit):'Review unavailable'}</p><p className="small">{chainName(review.before.chain)}</p><Address value={review.before.safe} label="Wallet" chain={review.before.chain}/>{!bound&&<Trouble sentence="This review belongs to another wallet or is no longer valid."/>}{bound&&<>{review.edit.kind==='set_bridge_recipient'&&<><p>Destination: {chainName(review.edit.destination_chain_id)}</p><Address value={review.edit.recipient} label="Recipient"/></>}<dl className="readable-details"><div><dt>Before</dt><dd>{displayControl(review.edit,review.before.state)}</dd></div><div><dt>After owner execution</dt><dd>{displayControl(review.edit,review.after)}</dd></div></dl>{review.warnings.map((w,i)=><p className="small" key={i}>{w}</p>)}</>}{error&&<Trouble sentence="That didn’t go through." primary={{label:"Check again",onClick:()=>void act('confirm')}}/>}
  <div className="actions"><button className="primary" disabled={busy||!bound||outcome==='cancelled'||outcome==='observed_active'} onClick={()=>void act('export')}>Simulate and download wallet transaction</button><button disabled={busy||!bound} onClick={()=>void act('confirm')}>Check active configuration</button><button disabled={busy||!bound||outcome==='cancelled'} onClick={()=>void act('cancel')}>Cancel draft</button></div>
  {outcome==='exported'&&<><p>Import this file in Safe Transaction Builder, review and execute it, then return to check the active configuration.</p>{link&&<a href={link} target="_blank" rel="noreferrer">Open this wallet <Glyph c="↗"/></a>}</>}
  {outcome&&<p role="status">{({exported:'Simulation passed for this exact reviewed control. No live transaction was sent.',observed_active:'Your wallet currently matches this reviewed configuration. This check does not identify a specific execution transaction.',awaiting_owner_execution:'The previous configuration is still active.',changed_since_review:'Configuration changed since this review. Refresh and prepare a new review.',cancelled:'Draft cancelled. An already downloaded or signed wallet transaction is not revoked.'} as Record<string,string>)[outcome]}</p>}
 </section>;
}
