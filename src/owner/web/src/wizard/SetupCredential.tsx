import { PreparationProgress, RUNNING_LEDE } from "./Working";
import {useEffect,useRef,useState} from 'react';
import { Trouble } from "./Trouble";
import {consoleCall} from '../api';
import {ScopedOperation} from '../console/scopedOperation';
import type {LiveSetupContext,SetupContext} from './setupIntegration';
type Identity={safe:string;expected_safe:string;expected_chain_id:number};
/** Orbit's answer to `acquire_credential`. The access key is free: there is no price, no payment and nothing to approve. */
interface Access {identity:Identity;status:string;credential_available?:boolean;key_state?:string;owner_words?:string}
/// No fee screen. Orbit sets up the free access key by itself while the owner sees the same running setup list;
/// only an answer Orbit can't get past (an old service asking for payment, a refusal) shows its own plain sentence.
export function SetupCredential({context,live}:{context:SetupContext;live:LiveSetupContext}){
 const scope=context.destination,key=JSON.stringify(scope),operation=useRef(new ScopedOperation()).current;operation.select(key);
 const [answer,setAnswer]=useState<Access|null>(null),[error,setError]=useState(false),[refresh,setRefresh]=useState(0);
 useEffect(()=>()=>operation.invalidate(),[operation]);
 const identity:Identity|null=scope?{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId}:null;
 const matches=(a:Access)=>!!identity&&a.identity?.safe===identity.safe&&a.identity.expected_chain_id===identity.expected_chain_id&&a.identity.expected_safe.toLowerCase()===identity.expected_safe.toLowerCase();
 useEffect(()=>{
  setAnswer(null);setError(false);if(!identity)return;
  const ticket=operation.begin();if(!ticket)return;
  void consoleCall<Access>('acquire_credential',identity).then(a=>{
   if(!operation.valid(ticket))return;
   if(!matches(a)){setError(true);return;}
   setAnswer(a);
   if(a.credential_available)void live.checkRequestStatus();
   // A short wait (busy or briefly unreachable) is tried again by itself, once, without the owner.
   else if(a.status==='waiting'&&refresh===0)setTimeout(()=>{if(operation.valid(ticket))setRefresh(n=>n+1);},5000);
  }).catch(()=>{if(operation.valid(ticket))setError(true);}).finally(()=>operation.finish(ticket));
 },[key,refresh]);
 const handover=live.rail?.stages.find(s=>s.id==='ownership_transferred');
 const keyWords=answer?.owner_words;
 const stopped=!!answer&&!answer.credential_available&&(answer.status!=='waiting'||refresh>0);
 if(error||stopped)return <section className="wz-stop" data-stop="credential" data-credential-status={answer?.status??'unreadable'}>
  {/* Setup can't continue from this country: Orbit's sentence alone, nothing to try again. */}
  <Trouble sentence={answer?.owner_words||'Orbit couldn’t finish setting up your access. Nothing was charged. Check again in a moment.'} primary={answer?.status==='country_not_supported'?undefined:{label:'Check again',onClick:()=>setRefresh(n=>n+1)}}/>
 </section>;
 return <section className="wz-stop wz-working" data-stop="credential" data-credential-status={answer?.status} data-key-state={answer?.key_state}>
  <h2 className="wz-h">Setting up your Orbit wallet.</h2>
  <p className="wz-lede" role="status">{RUNNING_LEDE}</p>
  {handover&&live.rail?<PreparationProgress stage={handover} stages={live.rail.stages} packageAccess="active"/>:<div className="wz-progress-bar" data-moving role="progressbar" aria-label="Setup progress"><span style={{width:'50%'}}/></div>}
  {answer?.credential_available&&keyWords&&<p className="wz-small wz-muted">{keyWords}</p>}
 </section>;
}
