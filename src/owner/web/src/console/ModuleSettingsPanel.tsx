import {Address} from '../wizard/Address';
import {chainName} from './ChainIcon';
import {Trouble} from '../wizard/Trouble';
import {useEffect,useState,useRef} from 'react';
import {formatUnits,isAddress} from 'viem';
import {getModuleSettings,moduleSettingsAction,type ModuleEdit,type ModuleOverview,type ModuleReview,type ModuleState,type ModuleSnapshot} from '../api';
import {readFeedLabels,swapperLabel} from './moduleDisplayLabels';
import {Glyph} from '../components/Glyph';
const zero='0x0000000000000000000000000000000000000000';
const address=(v:string)=>isAddress(v)&&v.toLowerCase()!==zero;
function FeedValue({state,token}:{state:ModuleState;token:string}){
 const route=state.feeds[token];
 if(!route?.registered)return <p>No price source for this token.</p>;
 return <div>{[route.first,route.second].filter(a=>a!==zero).map(a=><p key={a}><code>{a}</code><br/><span className="small">{ageWords(state.feed_thresholds_seconds[a])}</span></p>)}</div>;
}
/** A price's allowed age, in words: 3600 → "Price must be newer than 1 hour". */
export function ageWords(seconds:number|string|null|undefined):string {
 const n=Number(seconds);
 if(seconds==null||seconds===''||!Number.isSafeInteger(n)||n<=0)return 'Price age limit unknown';
 for(const [unit,size] of [['day',86400],['hour',3600],['minute',60]] as const)if(n%size===0){const k=n/size;return `Price must be newer than ${k} ${unit}${k===1?'':'s'}`;}
 return `Price must be newer than ${n} second${n===1?'':'s'}`;
}
function TargetsValue({state,id}:{state:ModuleState;id:number}){
 const t=state.swappers[id];return <dl className="readable-details"><div><dt>Approval</dt><dd><code>{t?.approval??'Unknown'}</code></dd></div><div><dt>Execution</dt><dd><code>{t?.execution??'Unknown'}</code></dd></div></dl>;
}
function download(batch:unknown,id:string){const url=URL.createObjectURL(new Blob([JSON.stringify(batch,null,2)],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download=`module-settings-${id.slice(0,12)}.json`;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);}

/** A feed row's title: the token's own symbol is not Orbit's, so the full
 * address always sits beside it (same rule as the transfer list). */
/** Orbit's own read of the token's symbol (`feed_symbols`), matched without case; undefined when unread. */
export function feedSymbol(overview:Pick<ModuleOverview,'feed_symbols'>|null,token:string):string|undefined {
 const hit=Object.entries(overview?.feed_symbols??{}).find(([a])=>a.toLowerCase()===token.toLowerCase())?.[1];
 return hit?.trim()||undefined;
}
export function FeedRowTitle({label,token}:{label:string|undefined;token:string}){
 return <><summary>{label??'Token without a name'}</summary><Address value={token} label="Token"/></>;
}
export function ModuleSettingsPanel({safe,kind,onStage}:{onStage?:(review:ModuleReview)=>Promise<void>;safe:string|null;kind:'feeds'|'swappers'}){
 const [overview,setOverview]=useState<ModuleOverview|null>(null),[refresh,setRefresh]=useState(0),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 const scope=useRef({key:`${safe}:${kind}`,generation:0,active:true});
 if(scope.current.key!==`${safe}:${kind}`){scope.current={key:`${safe}:${kind}`,generation:scope.current.generation+1,active:true};}
 useEffect(()=>{scope.current.active=true;return()=>{scope.current.active=false;scope.current.generation++;};},[]);
 async function request<T>(body:unknown):Promise<T>{const generation=scope.current.generation;const result=await moduleSettingsAction<T>(safe!,body);if(!scope.current.active||generation!==scope.current.generation)throw new Error('The selected wallet changed. Reopen its settings before continuing.');return result;}
 const [feedLabels,setFeedLabels]=useState<Record<string,string>>({});
 useEffect(()=>{let alive=true;setFeedLabels({});if(kind==='feeds'&&overview?.snapshot)void readFeedLabels(overview.snapshot).then(value=>{if(alive)setFeedLabels(value);}).catch(()=>{});return()=>{alive=false;};},[safe,kind,overview]);
 const [lookup,setLookup]=useState(''),[lookupResult,setLookupResult]=useState<{token:string;state:ModuleState}|null>(null);
 const [edit,setEdit]=useState<ModuleEdit|null>(null),[review,setReview]=useState<ModuleReview|null>(null),[ack,setAck]=useState(false),[outcome,setOutcome]=useState<string|null>(null);
 useEffect(()=>{setEdit(null);setReview(null);setAck(false);setOutcome(null);setLookup('');setLookupResult(null);},[safe,kind]);
 useEffect(()=>{if(!safe)return;let live=true;setOverview(null);setError(null);getModuleSettings(safe).then(v=>{if(live&&v.machine===safe)setOverview(v);}).catch(()=>live&&setError('On-chain settings are unavailable. Refresh to try again.'));return()=>{live=false;};},[safe,refresh]);
 const run=async(task:()=>Promise<void>)=>{setBusy(true);setError(null);try{await task();}catch(e){setError((e as Error).message);}finally{setBusy(false);}};
 const prepare=(value:ModuleEdit)=>run(async()=>{const next=await request<ModuleReview>({action:'prepare',edit:value});if(next.before.machine!==safe)throw new Error('Wallet changed. Refresh and review again.');setReview(next);setEdit(null);setAck(false);setOutcome(null);setRefresh(v=>v+1);});
 const open=(r:ModuleReview)=>{setReview(r);setEdit(null);setAck(false);setOutcome(null);setError(null);};
 if(!safe)return <p>Select a wallet first.</p>;
 const state=overview?.snapshot?.state;
 const reviews=overview?.reviews.filter(r=>kind==='feeds'?r.edit.kind.endsWith('feed'):r.edit.kind.endsWith('swapper'))??[];
 return <div className="module-settings"><div className="pr-head"><h3>{kind==='feeds'?'Price feeds':'Swappers'}</h3><button disabled={busy} onClick={()=>setRefresh(v=>v+1)}>Refresh</button></div>
 {error&&<Trouble sentence="Couldn’t read these settings." primary={{label:"Refresh",onClick:()=>setRefresh(v=>v+1)}}/>}
 {!overview&&!error&&<p role="status">Reading configuration…</p>}
 {overview?.snapshot_error&&<Trouble sentence="The current on-chain values couldn’t be read."/>}
 {overview?.snapshot&&<><p className="small muted">{chainName(overview.snapshot.chain)}</p><details><summary>Coverage</summary><p className="small">{overview.snapshot.inventory_note}. Add an address to inspect a custom route.</p></details></>}
 {state&&kind==='feeds'&&Object.entries(state.feeds).filter(([,v])=>v.registered).map(([token])=><details className="card" key={token}><FeedRowTitle label={feedSymbol(overview,token)??feedLabels[token.toLowerCase()]} token={token}/><FeedValue state={state} token={token}/><div className="actions"><button disabled={busy} onClick={()=>{const r=state.feeds[token];setReview(null);setEdit({kind:'set_feed',token,first:{feed:r.first,staleness_seconds:Number(state.feed_thresholds_seconds[r.first])},second:r.second===zero?null:{feed:r.second,staleness_seconds:Number(state.feed_thresholds_seconds[r.second])}});}}>Edit route</button><button disabled={busy} onClick={()=>prepare({kind:'remove_feed',token})}>Review removal</button></div></details>)}
 {state&&kind==='swappers'&&Object.entries(state.swappers).filter(([,v])=>v.approval!==zero||v.execution!==zero).map(([id])=><details className="card" key={id}><summary>{swapperLabel(Number(id),overview!.local_swappers)}</summary><TargetsValue state={state} id={Number(id)}/><p className="small">Local adapters: {Object.entries(overview!.local_swappers).filter(([,v])=>v===Number(id)).map(([k])=>k).join(', ')||'None'}</p><div className="actions"><button disabled={busy} onClick={()=>{setReview(null);setEdit({kind:'set_swapper',id:Number(id),adapter:Object.entries(overview!.local_swappers).filter(([,value])=>value===Number(id)).length===1?Object.entries(overview!.local_swappers).find(([,value])=>value===Number(id))![0]:'',input_token:'',output_token:'',input_amount_raw:''});}}>Edit targets</button><button disabled={busy} onClick={()=>prepare({kind:'remove_swapper',id:Number(id)})}>Review removal</button></div></details>)}
 {kind==='feeds'&&<div className="card"><label className="field"><span>Look up a token's current route</span><input value={lookup} onChange={e=>{setLookup(e.target.value);setLookupResult(null);}} placeholder="Token address"/></label><button disabled={busy||!address(lookup)} onClick={()=>run(async()=>{setLookupResult(null);const token=lookup;const snapshot=await request<ModuleSnapshot>({action:'inspect',selection:{tokens:[token],swapper_ids:[]}});if(snapshot.machine!==safe)throw new Error('Wallet changed. Refresh before continuing.');setOverview(old=>old?{...old,snapshot,snapshot_error:null}:null);const key=Object.keys(snapshot.state.feeds).find(k=>k.toLowerCase()===token.toLowerCase());if(!key)throw new Error('The token route could not be verified.');setLookupResult({token:key,state:snapshot.state});})}>Inspect route</button>{lookupResult&&<div role="status"><Address value={lookupResult.token} label="Token"/><FeedValue state={lookupResult.state} token={lookupResult.token}/>{!lookupResult.state.feeds[lookupResult.token].registered&&<button disabled={busy} onClick={()=>{setReview(null);setEdit({kind:'set_feed',token:lookupResult.token,first:{feed:'',staleness_seconds:3600},second:null});}}>Configure route</button>}</div>}</div>}
 <button disabled={busy||!state} onClick={()=>{setReview(null);setEdit(kind==='feeds'?{kind:'set_feed',token:'',first:{feed:'',staleness_seconds:3600},second:null}:{kind:'set_swapper',id:Number(Object.entries(state!.swappers).find(([,value])=>value.approval===zero&&value.execution===zero)?.[0]??-1),adapter:'',input_token:'',output_token:'',input_amount_raw:''});}}>Add {kind==='feeds'?'a feed':'or configure a swapper'}</button>
 {edit&&<ModuleEditor edit={edit} busy={busy} onChange={setEdit} onReview={()=>prepare(edit)} onCancel={()=>setEdit(null)}/>}
 {review&&<div className="card module-review"><h4>Review {review.edit.kind.endsWith('feed')?'feed route':'swapper targets'}</h4><p>{chainName(review.before.chain)}</p><Address value={review.before.safe} label="Wallet" chain={review.before.chain}/>
   {'token' in review.edit&&<Address value={review.edit.token} label="Token" chain={review.before.chain}/>}
   <div className="module-comparison">{[['Before',review.before.state],['After',review.after]].map(([label,value])=><div key={label as string}><h4>{label as string}</h4>{'token' in review.edit?<FeedValue state={value as ModuleState} token={review.edit.token}/>:<TargetsValue state={value as ModuleState} id={review.edit.id}/>}</div>)}</div>
   {review.feed_evidence&&<details><summary>Verified feed observations</summary><p>Token precision: {review.feed_evidence.token_decimals} decimals</p>{review.feed_evidence.legs.map(leg=><div key={leg.feed}><p>{leg.description}</p><p className="small">{formatUnits(BigInt(leg.answer_raw),leg.decimals)} · {leg.decimals} decimals · Updated {new Date(leg.updated_at*1000).toLocaleString()}</p><code>{leg.feed}</code></div>)}</details>}
   <div><h4>What this affects</h4>{review.warnings.slice(1).map(w=><p className="small" key={w}>{w}</p>)}{review.affected_known_tokens.length>0&&<details><summary>Known dependent tokens</summary><p>{review.affected_known_tokens.join(', ')}</p></details>}</div>
   <p className="small">{review.edit.kind==='set_feed'?'A feed route can expand token permissions. Verify its denomination and freshness limits.':'You need to execute the reviewed configuration change in your Safe app.'}</p>
   <label className="field"><span><input type="checkbox" disabled={busy} checked={ack} onChange={e=>setAck(e.target.checked)}/> I reviewed the targets, before/after values and permission effects.</span></label>
   <div className="actions">{onStage?<button className="primary" disabled={busy||!ack||outcome==='cancelled'} onClick={()=>run(async()=>{await onStage(review);setOutcome('staged');})}>Add to pending changes</button>:<button className="primary" disabled={busy||!ack||outcome==='cancelled'} onClick={()=>run(async()=>{const result=await request<{review_id:string;tx_builder_json:unknown;status:string}>({action:'export',review_id:review.id});if(result.review_id!==review.id)throw new Error('Review changed. Reload before exporting.');download(result.tx_builder_json,review.id);setOutcome('exported');})}>{busy?'Checking…':'Simulate and download wallet transaction'}</button>}
   <button disabled={busy} onClick={()=>run(async()=>{const result=await request<{status:string}>({action:'confirm',review_id:review.id});setOutcome(result.status);setRefresh(v=>v+1);})}>Check active configuration</button>
   <button disabled={busy} onClick={()=>run(async()=>{await request({action:'cancel',review_id:review.id});setOutcome('cancelled');setAck(false);})}>Cancel draft</button></div>
   {outcome==='observed_active'&&review.edit.kind==='set_swapper'&&<button disabled={busy||!ack} onClick={()=>run(async()=>{if(review.edit.kind!=='set_swapper')return;await request({action:'save_mapping',review_id:review.id,adapter:review.edit.adapter,expected:overview?.local_swappers[review.edit.adapter]??null});setOutcome('mapping_saved');})}>Save matching local adapter mapping</button>}
   {outcome==='observed_active'&&review.edit.kind==='remove_swapper'&&Object.entries(overview?.local_swappers??{}).filter(([,id])=>'id' in review.edit&&id===review.edit.id).map(([adapter,id])=><button key={adapter} disabled={busy||!ack} onClick={()=>run(async()=>{await request({action:'save_mapping',review_id:review.id,adapter,expected:id});setOutcome('mapping_saved');})}>Remove local {adapter} mapping</button>)}
   {outcome==='exported'&&overview?.safe_url&&<a href={overview.safe_url} target="_blank" rel="noreferrer">Open this wallet <Glyph c="↗"/></a>}
   {outcome&&<p role="status">{({staged:'Added to Pending changes. The combined owner batch still needs review and execution.',mapping_saved:'Saved. Restart Orbit to apply; on-chain settings are unchanged.',exported:'Simulation passed. Import the downloaded file in Safe Transaction Builder, review and execute it, then check the active configuration here.',observed_active:'The reviewed configuration is active on chain.',awaiting_owner_execution:'The previous configuration is still active. Owner execution has not been observed.',changed_since_review:'Configuration changed since this review. Refresh and prepare a new review.',cancelled:'Draft cancelled. An already downloaded or signed wallet transaction is not revoked.'} as Record<string,string>)[outcome]??'Refresh to verify the current configuration.'}</p>}
 </div>}
 {reviews.length>0&&<details><summary>Drafts ({reviews.length})</summary>{reviews.map(r=><div key={r.id}><button disabled={busy} onClick={()=>open(r)}>{draftKind[r.edit.kind]??r.edit.kind.replace(/_/g,' ')} · {new Date(r.created_at*1000).toLocaleString()}</button></div>)}</details>}
 </div>;
}

const draftKind:Record<string,string>={set_feed:'Feed route',remove_feed:'Feed removal',set_swapper:'Swapper targets',remove_swapper:'Swapper removal'};
function ModuleEditor({edit,busy,onChange,onReview,onCancel}:{edit:ModuleEdit;busy:boolean;onChange:(edit:ModuleEdit)=>void;onReview:()=>void;onCancel:()=>void}){
 let valid=false;
 if(edit.kind==='set_feed')valid=address(edit.token)&&address(edit.first.feed)&&edit.first.staleness_seconds>0&&(!edit.second||(address(edit.second.feed)&&edit.second.staleness_seconds>0));
 if(edit.kind==='set_swapper')valid=edit.adapter==='kyber'&&Number.isInteger(edit.id)&&edit.id>=0&&edit.id<=65535&&address(edit.input_token)&&address(edit.output_token)&&/^\d+$/.test(edit.input_amount_raw)&&BigInt(edit.input_amount_raw)>0n;
 return <div className="card settings-editor"><fieldset disabled={busy}>
 {edit.kind==='set_feed'&&<><p className="small muted">Feed address and how old its price may be (seconds).</p><label className="field"><span>Token address</span><input value={edit.token} onChange={e=>onChange({...edit,token:e.target.value})}/></label><label className="field"><span>First feed</span><input value={edit.first.feed} onChange={e=>onChange({...edit,first:{...edit.first,feed:e.target.value}})}/></label><label className="field"><span>Maximum age (seconds)</span><input type="number" min="1" value={edit.first.staleness_seconds} onChange={e=>onChange({...edit,first:{...edit.first,staleness_seconds:Number(e.target.value)}})}/></label><label><input type="checkbox" checked={!!edit.second} onChange={e=>onChange({...edit,second:e.target.checked?{feed:'',staleness_seconds:3600}:null})}/> Two-leg conversion route</label>{edit.second&&<><label className="field"><span>Second feed</span><input value={edit.second.feed} onChange={e=>onChange({...edit,second:{...edit.second!,feed:e.target.value}})}/></label><label className="field"><span>Second maximum age (seconds)</span><input type="number" min="1" value={edit.second.staleness_seconds} onChange={e=>onChange({...edit,second:{...edit.second!,staleness_seconds:Number(e.target.value)}})}/></label></>}</>}
 {edit.kind==='set_swapper'&&<><label className="field"><span>Swapper ID</span><input type="number" min="0" max="65535" value={edit.id<0?'':edit.id} placeholder="Choose an ID" onChange={e=>onChange({...edit,id:e.target.value===''?-1:Number(e.target.value)})}/></label><label className="field"><span>Adapter</span><select value={edit.adapter} onChange={e=>onChange({...edit,adapter:e.target.value})}><option value="">Choose adapter</option><option value="kyber">Kyber</option></select></label><p className="small">A current quote verifies the router targets. This quote is not executed.</p><label className="field"><span>Input token address</span><input value={edit.input_token} onChange={e=>onChange({...edit,input_token:e.target.value})}/></label><label className="field"><span>Output token address</span><input value={edit.output_token} onChange={e=>onChange({...edit,output_token:e.target.value})}/></label><label className="field"><span>Quote amount (raw input-token units)</span><input inputMode="numeric" value={edit.input_amount_raw} onChange={e=>onChange({...edit,input_amount_raw:e.target.value})}/></label></>}
 <div className="actions"><button className="primary" disabled={!valid} onClick={onReview}>Validate and review</button><button onClick={onCancel}>Cancel</button></div></fieldset></div>;
}
