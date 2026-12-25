import {OrbitSilent,READ_LIMIT_MS,patientKey,patientRead} from '../transport';
import {ownersMismatch} from './ownersMismatch';
import type {ReviewedBatchIdentity} from '../api';
import type {SafeScope} from '../console/ownerNavigation';
import {sameScope} from '../console/ownerNavigation';
import {parseEnvelope,parseScopedEnvelope,scopedRail,recordBody,type SetupReport} from './envelope';
import type {SetupContext,ScopedSetupTransport,SetupProtectionTransport,SetupArtifact,GuardianFundingPlan,LastSetupRequest} from './setupIntegration';
import {reviewedMatchesScope} from './setupIntegration';
import {guardianPlanMatches} from './setupReads';
import {isReplacement,openTransfer,shownPlan} from './openTransfer';
import {getRpcSettings,refusalData} from '../api';

/** A connection the user saved for this network (or one set in Orbit's environment) is kept; the public one is recorded only
 *  where none exists. A settings read that fails changes nothing. */
/** Orbit kept the user's own connection instead of a public one; nothing changed, so setup carries on. */
export function connectionKept(e:unknown):boolean{return refusalData(e)?.code==='private_connection_kept';}
export async function ownerConnectionSaved(chain:string):Promise<boolean>{
 try{const s=await getRpcSettings();return s.environment_managed||s.rows.some(r=>r.chain===chain&&r.saved_endpoints.length>0);}catch{return false;}
}

export function setupScope(context:SetupContext) {
 if(!context.chain||!Number.isSafeInteger(context.chainId)||context.chainId<=0)throw new Error('Setup network identity is unavailable.');
 if(context.destination&&(context.destination.chain!==context.chain||context.destination.chainId!==context.chainId))throw new Error('Setup destination differs from the selected network.');
 if(context.source&&(!context.contextRevision||!context.returnTo))throw new Error('Refresh the add-chain source context before continuing.');
 return {
  expected_destination_chain_id:context.chainId,
  ...(context.destination?{destination_safe:context.destination.safe,expected_destination_safe:context.destination.address}:{}),
  ...(context.source?{source_safe:context.source.safe,expected_source_safe:context.source.address,expected_source_chain_id:context.source.chainId,context_revision:context.contextRevision,return_to:context.returnTo}:{}),
 };
}
/**
 * The one identity shape the console tools take: `safe` names the Safe, every check stays stated. The owner HTTP routes (rail,
 * last run, artifact, finalize) keep their own `setup_scope` query, which is not a tool.
 */
export function setupIdentity(context:SetupContext) {
 setupScope(context);
 return {
  expected_chain_id:context.chainId,
  ...(context.destination?{safe:context.destination.safe,expected_safe:context.destination.address}:{}),
  ...(context.source?{source_safe:context.source.safe,expected_source_safe:context.source.address,expected_source_chain_id:context.source.chainId,context_revision:context.contextRevision,return_to:context.returnTo}:{}),
 };
}
function checkScope(value:any,context:SetupContext):void {
 const scope=value?.setup_scope;
 if(!scope||scope.chain!==context.chain||scope.chain_id!==context.chainId)throw new Error('Setup response does not identify the selected network.');
 if(context.destination&&(scope.safe!==context.destination.safe||scope.address?.toLowerCase()!==context.destination.address.toLowerCase()))throw new Error('Setup response belongs to another wallet.');
 if(context.source&&(scope.source_safe!==context.source.safe||scope.source_address?.toLowerCase()!==context.source.address.toLowerCase()||scope.source_chain_id!==context.source.chainId))throw new Error('Setup response belongs to another source wallet.');
}
function identity(scope:SafeScope){return {safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId};}
function sourceIdentity(scope:SafeScope){return {source_safe:scope.safe,expected_source_safe:scope.address,expected_source_chain_id:scope.chainId};}
function destination(context:SetupContext):SafeScope {
 setupScope(context);
 if(!context.destination)throw new Error('A verified destination wallet is required.');
 return context.destination;
}
/** A read that ends as unanswered after the page's usual limit; the request is dropped with it. */
async function limitedRead<T>(ask:(signal:AbortSignal)=>Promise<T>):Promise<T> {
 const stop=new AbortController();let timer:ReturnType<typeof setTimeout>|undefined;
 try{return await Promise.race([ask(stop.signal),new Promise<never>((_ok,no)=>{timer=setTimeout(()=>{no(new OrbitSilent());stop.abort();},READ_LIMIT_MS);})]);}
 finally{clearTimeout(timer);}
}
/** How long the setup page waits for a protection plan (SetupFunding's PLAN_READ_MS). */
const SETUP_PLAN_WAIT_MS=30_000;
/** Actual guarded owner endpoints. No browser-generated transaction or receipt. */
export function createSetupTransports(token:string,request:typeof fetch=fetch):{transport:ScopedSetupTransport;protection:SetupProtectionTransport} {
 const call=async(path:string,body?:unknown,signal?:AbortSignal):Promise<any>=>{
  let response:Response,value:any;
  try{
   response=await request(path,{method:body===undefined?'GET':'POST',headers:{Authorization:`Bearer ${token}`,...(body===undefined?{}:{'Content-Type':'application/json'})},cache:'no-store',signal,...(body===undefined?{}:{body:JSON.stringify(body)})});
   value=await response.json();
  }catch(e){throw Object.assign(e instanceof Error?e:new Error('Orbit didn’t answer.'),{noAnswer:true});}
  // Typed refusal data rides with the error, so the page keys on a code. A refusal's own owner_words (setup-scope refusals carry them) are what any screen shows.
  const ownerWords=typeof value?.data?.owner_words==='string'&&value.data.owner_words.trim()?value.data.owner_words.trim():null;
  // The HTTP status rides along too: a typed 4xx is Orbit refusing before anything was sent.
  if(!response.ok||value?.isError)throw Object.assign(new Error(ownerWords||value.error||value.explanation||value.why||'The scoped setup request could not be verified.'),{status:response.status,data:value?.data,body:value});
  return value;
 };
 const tool=(name:string,body:unknown)=>call(`/api/console/${name}`,body);
 const args=(context:SetupContext)=>({chain:context.chain,...setupIdentity(context)});
 const ownerRouteArgs=(context:SetupContext)=>({chain:context.chain,setup_scope:setupScope(context)});
 const query=(context:SetupContext,id?:ReviewedBatchIdentity)=>{
  const values=new URLSearchParams({chain:context.chain,setup_scope:JSON.stringify(setupScope(context))});
  if(id)values.set('reviewed_batch',JSON.stringify(id));return values.toString();
 };
 const transport:ScopedSetupTransport={
  readRail:async(context,signal)=>{
   let value:unknown;
   try{value=await call(`/api/onboarding/rail?${query(context)}`,undefined,signal);}
   catch(e){
    // No network connection for this chain is Orbit's answer about the network, sent before any wallet is read (so unscoped).
    // Shown as it is; any other refusal stays an error.
    const data=(e as {body?:unknown}).body as {outcome?:unknown;chain?:unknown}|undefined;
    if(data?.outcome==='not_addressable'&&data.chain===context.chain){const env=parseEnvelope(data,true);if(env.outcome==='not_addressable')return env;}
    throw e;
   }
   const scoped=parseScopedEnvelope(value);checkScope(scoped,context);return scopedRail(scoped);},
  readLastRun:async(context,signal)=>{const value=await call(`/api/onboarding/last-run?${query(context)}`,undefined,signal);checkScope(value,context);if(typeof value.exists!=='boolean')throw new Error('Saved request status is unavailable.');return value as LastSetupRequest;},
  run:async(context,revisions)=>await tool('run_quick_setup',{...args(context),...revisions}) as SetupReport,
  recordRpc:async(context,profile)=>{await tool('record_rpc_profile',{...args(context),...profile});},
  recordInputs:async(context,input)=>{
   const scope=setupIdentity(context);
   // Input scope is validated again by the backend after the RPC profile write.
   // A first setup's default public connection never replaces one the user saved.
   const keep=!context.source&&input.rpcProfile==='public'&&await ownerConnectionSaved(context.chain);
   const profile=keep?{}:await tool('record_rpc_profile',{chain:context.chain,...scope,kind:input.rpcProfile,...(input.rpcProfile==='private'?{url:input.rpcUrl}:{})}).catch((e:unknown)=>{if(connectionKept(e))return {};throw e;});
   let nextScope=scope;
   if(context.source){
    const refreshed=profile.setup_context;
    if(!refreshed||typeof refreshed.revision!=='string'||refreshed.source?.machine!==context.source.safe||refreshed.source?.safe?.toLowerCase()!==context.source.address.toLowerCase()||refreshed.source?.chain_id!==context.source.chainId||refreshed.destination?.chain!==context.chain||refreshed.destination?.chain_id!==context.chainId||(context.destination&&(refreshed.destination.machine!==context.destination.safe||refreshed.destination.safe?.toLowerCase()!==context.destination.address.toLowerCase()))||refreshed.return_to?.page!==context.returnTo)throw new Error('The network connection changed the setup context. Refresh before recording inputs.');
    nextScope={...scope,context_revision:refreshed.revision};
   }
   const answer=await tool('record_quick_setup_inputs',{...recordBody(context.chain,input),...nextScope});
   // The recorded owners differ from a fresh read of the source wallet; the user decides.
   const differ=context.source?ownersMismatch(answer):null;
   if(differ&&!input.ownersConfirmed)throw differ;
  },
  selectPackages:async(context,packageIds)=>await tool('select_setup_packages',{...args(context),package_ids:packageIds}) as import('./setupIntegration').PackageSelectionAnswer,
  selectTransport:async(context,selected)=>{
   if(selected!=='owner_export')throw new Error('The verified Safe service is the default. A saved export choice cannot be silently changed.');
   await tool('use_owner_export_for_setup',args(context));
  },
  discardBatch:async context=>{await tool('discard_setup_batch',args(context));},
  recoverBatch:async(context,id)=>{
   if(id&&!reviewedMatchesScope(id,destination(context)))throw new Error('The saved batch belongs to another wallet.');
   const value=await limitedRead(signal=>call(`/api/onboarding/artifact?${query(context,id)}`,undefined,signal));checkScope(value,context);
   if(value.artifact===null)return null;
   const artifact=value.artifact as SetupArtifact;
   if(!artifact||typeof artifact.json!=='string'||!artifact.body||!reviewedMatchesScope(artifact.identity,destination(context))||(id&&artifact.identity.safe_tx_hash.toLowerCase()!==id.safe_tx_hash.toLowerCase())||!reviewedMatchesScope(artifact.body.reviewed_batch,destination(context))||artifact.body.reviewed_batch.safe_tx_hash.toLowerCase()!==artifact.identity.safe_tx_hash.toLowerCase())throw new Error('The original reviewed batch could not be recovered.');
   JSON.parse(artifact.json); // Validate the original bytes; never reserialize them.
   return artifact;
  },
  finalize:async(context,id)=>{
   if(!reviewedMatchesScope(id,destination(context)))throw new Error('Finalization belongs to another wallet.');
   const value=await call('/api/onboarding/finalize',{...ownerRouteArgs(context),reviewed_batch:id});
   if(!Array.isArray(value.content)||value.isError)throw new Error('Exact setup finalization is unverified.');
   const result=value.content.find((part:any)=>part.type==='text'&&typeof part.text==='string');
   if(!result)throw new Error('Exact setup finalization is unavailable.');
   const body=JSON.parse(result.text);
   if(body.error||body.finalization?.finalized!==true)throw new Error(body.error||'The local root is not yet active. Refresh and resume exact finalization.');
  },
 };
 const protection:SetupProtectionTransport={
  plan:async context=>{
   const scope=destination(context),path='/api/console/get_protection_plan',body=identity(scope);
   const value=await patientRead(patientKey(path,body)!,signal=>call(path,body,signal),SETUP_PLAN_WAIT_MS) as GuardianFundingPlan;
   if(!guardianPlanMatches(value,scope))throw new Error('Protection review does not match this wallet.');
   const shown=shownPlan(value);return shown===value||guardianPlanMatches(shown,scope)?shown:value;
  },
  enable:async(context,plan)=>{
   const scope=destination(context);
   if(!guardianPlanMatches(plan,scope)||!plan.available)throw new Error('Refresh and review current protection funding.');
   // An offer names the payment it takes the place of; Orbit refuses it without. When that one landed after all, Orbit
   // answers with its plan.
   const offered=isReplacement(plan);
   const value=await tool('enable_guardian_protection',{...identity(scope),revision:plan.revision,...(offered?{replaces:plan.replaces!.revision}:{})});
   if(!guardianPlanMatches(value,scope)||value.revision!==plan.revision&&!(offered&&value.revision===plan.replaces!.revision))throw new Error('Protection request outcome is unverified. Check the saved request.');
  },
  // Orbit's answer can already name a newer plan once the payment has moved on, so only the wallet has to match.
  resend:async(context,plan)=>{
   const scope=destination(context);
   if(!guardianPlanMatches(plan,scope)||!openTransfer(plan))throw new Error('Refresh and review current protection funding.');
   const value=await tool('enable_guardian_protection',{...identity(scope),revision:plan.revision});
   if(!guardianPlanMatches(value,scope))throw new Error('Protection request outcome is unverified. Check the saved request.');
  },
  startAgain:async(context,plan)=>{
   const scope=destination(context);
   if(!guardianPlanMatches(plan,scope)||!plan.watchdog_start_failed||isReplacement(plan))throw new Error('Refresh and review current protection.');
   const value=await tool('enable_guardian_protection',{...identity(scope),revision:plan.revision});
   if(!guardianPlanMatches(value,scope))throw new Error('Protection request outcome is unverified. Check the saved request.');
  },
  bridgeEligibility:async(source,dest)=>{
   const value=await tool('get_setup_bridge_eligibility',{...sourceIdentity(source),...identity(dest)});
   if(!value||!sameScope(value.source,source)||!sameScope(value.destination,dest)||typeof value.routeAvailable!=='boolean'||typeof value.canonicalUsdc!=='boolean'||value.decimals!==6||!/^\d+$/.test(value.balanceRaw)||!Number.isFinite(Date.parse(value.expiresAt)))throw new Error('The source balance and bridge route could not be verified.');return value;
  },
 };
 return {transport,protection};
}
