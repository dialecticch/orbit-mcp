import {ProposerApprove,registrationFellBack} from './ProposerApprove';
import {useEffect,useRef,useState} from 'react';
import { Trouble } from "./Trouble";
import {STEP_UNCONFIRMED,lostAnswer} from "../transport";
import {PREPARATION_COPY} from "./envelope";
import {ScopedOperation} from '../console/scopedOperation';
import {Proposer} from './Proposer';
import {serviceFault} from './types';
import {SafeKeyRecovery} from './SafeKeyRecovery';
import {walletCreated,type LiveSetupContext,type ScopedSetupTransport,type SetupContext} from './setupIntegration';
export function SetupProposer({context,live,transport}:{context:SetupContext;live:LiveSetupContext;transport?:ScopedSetupTransport}) {
 const key=JSON.stringify(context),operation=useRef(new ScopedOperation()).current;operation.select(key);
 const [busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 useEffect(()=>{setBusy(false);setError(null);return()=>operation.invalidate();},[key,operation]);
 const stage=live.rail?.stages.find(s=>s.id==='proposer_set');
 if(!stage)return <p role="status">Proposer status unavailable. Check setup status.</p>;
 const validAddress=(a:string|null|undefined):a is string=>!!a&&/^0x[0-9a-f]{40}$/i.test(a)&&!/^0x0{40}$/i.test(a);
 const scope=live.rail?.setupScope;
 const wallet=scope?.chain===context.chain&&scope.chain_id===context.chainId&&validAddress(scope.address)?scope.address:null;
 const deployed=validAddress(scope?.module)?wallet:null;
 const safe=[context.destination?.address,live.readiness?.safe_address,deployed,live.rail?.safe].find(validAddress)??null;
 const fault=serviceFault(stage.status)??live.runFault??null;
 // A module skipped because it is created in the owner's approval counts as made. It has no address yet, so the wallet
 // alone is enough while Safe's service doesn't answer or the step is Orbit's own to run: no other button here could go on.
 const open=stage.status.kind==='pending'&&stage.authority==='auto';
 const needsRecording=!validAddress(live.readiness?.safe_address)&&walletCreated(live.rail?.stages)&&(deployed!==null||(wallet!==null&&(fault!==null||open)));
 const canRegister=stage.status.kind==='pending'&&stage.authority==='auto'&&live.rail?.current_stage_id==='proposer_set'
  &&validAddress(deployed)&&validAddress(safe)&&safe.toLowerCase()===deployed.toLowerCase()&&validAddress(live.rail?.operator);
 // The last run stopped after the wallet step: the Safe's receipt shows predicted = actual for this setup's own address,
 // the module step reads not done (never unknown) and the driver's next step is that module step. Only then may Continue
 // setup start the same run again; while the wallet deploy is uncertain the Create screen's Check again stays instead.
 const qs=live.status?.quick_setup?.[context.chain];
 const step=(id:string)=>qs?.steps.find(s=>s.state===id);
 const safeReceipt=step('safe_deployed')?.receipt;
 const predicted=typeof safeReceipt?.predicted==='string'?safeReceipt.predicted:null,actual=typeof safeReceipt?.actual==='string'?safeReceipt.actual:null;
 const continueStopped=!needsRecording&&!canRegister&&!!qs?.stopped_because&&step('safe_deployed')?.verdict==='done'
  &&validAddress(predicted)&&validAddress(actual)&&predicted.toLowerCase()===actual.toLowerCase()
  &&scope?.chain===context.chain&&scope.chain_id===context.chainId&&validAddress(scope.address)&&scope.address.toLowerCase()===actual.toLowerCase()
  &&step('module_deployed')?.verdict==='not_done'&&qs.next.kind==='run'&&qs.next.state==='module_deployed';
 const canGo=continueStopped&&!canRegister?(live.canRun||!!live.canContinueModule):live.canRun;
 const resume=async()=>{
  if((!needsRecording&&(!(canRegister||continueStopped)||!canGo))||live.running||live.awaitingConfirmation||live.runError)return;
  const ticket=operation.begin();if(!ticket)return;setBusy(true);setError(null);
  try{await live.run();}
  catch(e){if(operation.valid(ticket))setError(lostAnswer(e)?STEP_UNCONFIRMED:(e as Error).message);}
  finally{if(operation.finish(ticket))setBusy(false);}
 };
 const exportBatch=async()=>{
  if(!transport||live.running||live.awaitingConfirmation)return;
  const ticket=operation.begin();if(!ticket)return;setBusy(true);setError(null);
  try{await transport.selectTransport(context,'owner_export');if(operation.valid(ticket))live.recheck();}
  catch(e){if(operation.valid(ticket))setError(lostAnswer(e)?STEP_UNCONFIRMED:(e as Error).message);}
  finally{if(operation.finish(ticket))setBusy(false);}
 };
 const handoff=live.readiness?.handoff;
 // Safe's service did not answer: owner export is the one primary action; trying again is secondary. Typed on the stage's
 // code or on the run report's stop code (the set-proposer path stops the run instead of marking the stage), never on any text.
 const serviceDown=fault!==null;
 const busyService=fault==='rate_limited'||fault==='monthly_quota';
 const exportPrimary=serviceDown&&!!transport&&!needsRecording;
 // A fault from the last run stays until a new run. Where Orbit registers the proposal key itself, trying the
 // service again (or saving a key) runs that step again, so the fault clears or comes back fresh; never only a re-read.
 const retryService=()=>canRegister&&live.canRun&&!needsRecording?resume():live.checkRequestStatus();
 const serviceActions=serviceDown?<>
  {needsRecording&&<button className="wz-primary" disabled={busy||live.running||live.awaitingConfirmation||!!live.runError} onClick={()=>void resume()}>{live.running?'Resuming…':'Resume setup'}</button>}
  {exportPrimary&&<button className="wz-primary" disabled={busy||live.running||live.awaitingConfirmation} onClick={()=>void exportBatch()}>{busy?'Saving…':'Use owner export'}</button>}
  {busyService&&!needsRecording&&<SafeKeyRecovery scopeKey={key} onSaved={()=>retryService()}/>}
  <button className="wz-ghost" disabled={busy||live.running} onClick={()=>void retryService()}>Try the service again</button>
 </>:null;
 return <><Proposer stage={stage} safe={safe} operator={live.rail?.operator??null} readyToContinue={canRegister&&!needsRecording&&!serviceDown} stoppedContinue={continueStopped&&!serviceDown} owners={handoff?{operatorIsOwner:handoff.operator_is_owner??null,humanOwnerCount:handoff.human_owner_count??null}:null} ownersLoading={!live.status} exportOffered={exportPrimary} runFault={serviceFault(stage.status)?null:live.runFault??null} actions={serviceActions} onRecheck={()=>void live.checkRequestStatus()}
 approve={context.destination?.safe?<ProposerApprove safe={context.destination.safe} safeAddress={context.destination.address} chain={context.chain} chainId={context.chainId} owners={live.status?.predicted_safe?.owners??null} onOutcome={outcome=>{if(registrationFellBack(outcome))void exportBatch();}} onDone={()=>live.checkRequestStatus()}/>:null}/>
  {(live.preparationError===PREPARATION_COPY.save_safe||live.preparationError===PREPARATION_COPY.activate_safe)&&<Trouble sentence={live.preparationError}/>}
  {live.runError&&<Trouble sentence={live.runErrorLine??"Setup stopped before finishing. Check the current status before continuing."}/>}
  {live.runWait&&(needsRecording||canRegister||continueStopped)&&<Trouble sentence={live.runWait}/>}
  {needsRecording&&<p className="wz-small">{deployed?'Your wallet and module are deployed. Resume to finish saving this setup; they will not be deployed again.':'Your wallet is created. Resume to finish saving this setup; it will not be created again.'}</p>}
  {needsRecording&&!serviceDown&&<button className="wz-primary" disabled={busy||live.running||live.awaitingConfirmation||!!live.runError} onClick={()=>void resume()}>{live.running?'Resuming…':live.runWait?'Try again':'Resume setup'}</button>}
  {canRegister&&!needsRecording&&!serviceDown&&!live.stopped&&<button className="wz-primary" disabled={busy||!live.canRun||live.running||live.awaitingConfirmation||!!live.runError} onClick={()=>void resume()}>{live.runWait?'Try again':'Continue setup'}</button>}
  {continueStopped&&!serviceDown&&!live.stopped&&<button className="wz-primary" disabled={busy||!canGo||live.running||live.awaitingConfirmation||!!live.runError} onClick={()=>void resume()}>{live.runWait?'Try again':'Continue setup'}</button>}
  {live.awaitingConfirmation&&<p className="wz-small" role="status">A setup request is still unconfirmed. Check its status before continuing.</p>}
  {error&&(error===STEP_UNCONFIRMED?<Trouble sentence={error} primary={{label:"Check again",disabled:busy,onClick:()=>{setError(null);live.recheck();}}}/>:<Trouble sentence="That step did not complete. Nothing was sent twice."/>)}
  {/* The page checks by itself; the file route is a quiet alternative, not a second big button. */}
  {transport&&!needsRecording&&!serviceDown&&<p className="wz-small"><button className="wz-text-link" disabled={busy||live.running||live.awaitingConfirmation} onClick={()=>void exportBatch()}>{busy?'Saving…':'Approve with a file instead'}</button></p>}
 </>;
}
