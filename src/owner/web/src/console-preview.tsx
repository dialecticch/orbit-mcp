// Development-only interactive fixture. Every API call stays in this page.
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Console } from './console/Console';
import type { SafeSettings, NetworkCapability, ModuleState, ModuleReview } from './api';
import './styles.css';
import './quiet.css';
const address='0x1111111111111111111111111111111111111111', owner='0x2222222222222222222222222222222222222222';
let access:'unpaid'|'granted'|'unknown'='unpaid', rpcRevision=1, saved=false;
const calls:{path:string;body:unknown}[]=[];
Object.assign(window,{consoleFixtureCalls:calls});
const observed=<T,>(value:T)=>({status:'observed' as const,value,reason:null});
const unknown=<T,>()=>({status:'unknown' as const,value:null as T|null,reason:'Not verified'});
function settings(machine:string,delegator:string|null):SafeSettings {
  return {machine,chain:'base',chain_id:8453,kit_version:'RC24 sample',safe:machine==='alpha'?address:owner,module:'0x3333333333333333333333333333333333333333',safe_url:null,explorer_url:null,settings_url:null,native_symbol:'ETH',observed_at:new Date().toISOString(),queried_delegator:delegator,
    onchain:{block:45660414,owners:observed([owner]),threshold:observed(1),module_enabled:observed(true),operator:{address:'0x4444444444444444444444444444444444444444',registered:observed(true),native_balance_wei:observed('2500000000000000')},guardian:{address:null,registered:unknown<boolean>(),native_balance_wei:unknown<string>()}},
    proposers:{status:'unknown',rows:[],total:null,offset:0,next_offset:null,complete:false,reason:'Safe service quota reached. Proposer status is unknown.'},proposer_owner_check:'current_owners_verified'};
}
const token='0x5555555555555555555555555555555555555555', feed='0x6666666666666666666666666666666666666666';
let moduleState:ModuleState={root:'0x'+'aa'.repeat(32),mode:2,accounting_currency:zeroAddress(),feeds:{[token]:{registered:true,first:feed,second:zeroAddress()}},feed_thresholds_seconds:{[feed]:'3600'},swappers:{0:{approval:owner,execution:owner}}};
function zeroAddress(){return '0x0000000000000000000000000000000000000000';}
let moduleReviews:ModuleReview[]=[];const cancelledReviews=new Set<string>();
let mapped:Record<string,number>={kyber:0};
const snapshot=(machine:string)=>({machine,chain:'base',chain_id:8453,safe:machine==='alpha'?address:owner,module:owner,block:45660414,inventory_complete:false,inventory_note:'Sample checked entries only',state:structuredClone(moduleState)});
window.fetch=async(input,init)=>{
  const url=new URL(String(input),location.origin), path=url.pathname;
  const args=JSON.parse(String(init?.body??'{}')); calls.push({path,body:args});
  const ok=(body:unknown,status=200)=>new Response(JSON.stringify(body),{status,headers:{'Content-Type':'application/json'}});
  if(path==='/api/console/list_safes')return ok(['alpha','beta'].map((name,i)=>({name,chain:'base',safe:i?owner:address,module:owner,default_context:!i})));
  if(path==='/api/console/list_packages')return ok({packages:[{package_id:'sample/yield',name:'Sample yield',version:'1.0.0',curator:{id:'sample',pubkey:owner},content_only:false,chains:[8453],access_min_tier:'pro',requires_paid_entitlement:true,installed_on:[],update_available:false}],rejected:[],note:'Sample catalog'});
  if(path==='/api/console/get_package')return ok({name:'Sample yield',risk:'Moderate',assets:['USDC'],permissions:{recipient:owner}});
  if(path==='/api/console/get_billing_status')return ok({safe:args.safe,safe_address:args.safe==='alpha'?address:owner,safe_source:'explicit',curators:[{curator:'sample',package_id:'sample/yield',read:access==='unknown'?'unanswered':'reported',safe_binding:{matches:true},package_access:access==='unknown'?{status:'unknown'}:{status:'verified',rank:access==='granted'?2:0},billing:access==='unknown'?null:{layers:[],effective_tier:{id:access==='granted'?'pro':'free',rank:access==='granted'?2:0,paid_rank:0,granted_rank:access==='granted'?2:0}}}]});
  if(path==='/api/console/install_package')return access==='granted'?ok({installed:true}):ok({error:'Access not verified'},422);
  if(path==='/api/console/present_subscription_quote')return ok({safe:args.safe,safe_address:address,payment_network:{chain:'base',chain_id:8453},packages:[{package_id:'sample/subscribe',tier:args.tier,price_raw:'20000',price_human:'0.02',token:owner,token_symbol:'USDC',period_s:2592000,spender:owner,source:'signed_catalog'}]});
  if(path==='/api/console/confirm_subscription')return ok({confirmed:true});
  if(path==='/api/console/check_now')return ok({curators:[{collect:{outcome:'pending'}}]});
  if(path.startsWith('/api/settings/module/')){
    const machine=decodeURIComponent(path.split('/').slice(-1)[0]);
    if(!init?.method)return ok({machine,snapshot:snapshot(machine),reviews:moduleReviews,local_swappers:mapped});
    if(args.action==='inspect'){const value=snapshot(machine);for(const token of args.selection?.tokens??[])value.state.feeds[token]??={registered:false,first:zeroAddress(),second:zeroAddress()};return ok(value);}
    if(args.action==='prepare'){
      const before=snapshot(machine),after=structuredClone(before.state),edit=args.edit;
      if(edit.kind==='set_feed'){after.feeds[edit.token]={registered:true,first:edit.first.feed,second:edit.second?.feed??zeroAddress()};after.feed_thresholds_seconds[edit.first.feed]=String(edit.first.staleness_seconds);}
      if(edit.kind==='remove_feed')after.feeds[edit.token]={registered:false,first:zeroAddress(),second:zeroAddress()};
      if(edit.kind==='set_swapper')after.swappers[edit.id]={approval:feed,execution:feed};
      if(edit.kind==='remove_swapper')after.swappers[edit.id]={approval:zeroAddress(),execution:zeroAddress()};
      const review:ModuleReview={id:String(moduleReviews.length+1).padStart(64,'0'),created_at:Math.floor(Date.now()/1000),edit,before,after,affected_known_tokens:[],warnings:['Draft only','A feed route can expand permitted tokens. Shared freshness changes can affect other routes.'],feed_evidence:edit.kind==='set_feed'?{token_decimals:6,legs:[{feed:edit.first.feed,description:'Sample USDC / USD',decimals:8,answer_raw:'100000000',updated_at:Math.floor(Date.now()/1000)}]}:null};
      moduleReviews.unshift(review);return ok(review);
    }
    const review=moduleReviews.find(r=>r.id===args.review_id);if(!review)return ok({error:'Review unavailable'},422);
    if(args.action==='cancel'){cancelledReviews.add(review.id);return ok({status:'cancelled'});}
    if(args.action==='export'&&new URLSearchParams(location.search).has('delayed_export'))await new Promise(resolve=>setTimeout(resolve,700));
    if(args.action==='export')return cancelledReviews.has(review.id)?ok({error:'Review cancelled'},422):ok({review_id:review.id,status:'simulated_awaiting_owner_execution',tx_builder_json:{version:'1.0',chainId:'8453',transactions:[]}});
    if(args.action==='confirm')return ok({status:JSON.stringify(moduleState)===JSON.stringify(review.after)?'observed_active':'awaiting_owner_execution'});
    if(args.action==='save_mapping'){if(review.edit.kind==='set_swapper')mapped[args.adapter]=review.edit.id;else delete mapped[args.adapter];return ok({saved:true,reload_required:true});}
  }
  if(path.startsWith('/api/settings/safe/'))return ok(settings(decodeURIComponent(path.split('/').slice(-1)[0]),url.searchParams.get('delegator')));
  if(path==='/api/settings/rpcs'){
    if(init?.method==='POST'){
      if(args.endpoints.some((e:unknown)=>typeof e==='string'&&!e.startsWith('https://valid.invalid/')))return ok({error:'Chain mismatch'},422);
      saved=true;rpcRevision++;return ok({saved:true,reload_required:true});
    }
    return ok({revision:String(rpcRevision),environment_managed:false,rows:[{chain:'base',chain_id:8453,active_endpoints:['https://•••'],saved_endpoints:['https://•••'],activation_pending:saved,editable:true}]});
  }
  return ok({error:'This sample has no external connection.'},503);
};
function Preview(){const [safe,setSafe]=useState<string|null>('alpha');return <><aside style={{padding:12,borderBottom:'1px solid #ddd'}}>Sample data · no transactions <button onClick={()=>{access='granted';}}>Grant sample plan</button><button onClick={()=>{access='unknown';}}>Make status unavailable</button><button onClick={()=>{access='unpaid';}}>Reset to unpaid</button><button onClick={()=>{if(moduleReviews[0])moduleState=structuredClone(moduleReviews[0].after);}}>Execute sample review</button></aside><Console selectedSafe={safe} onSelectSafe={setSafe} onAddChain={()=>{}} onApprovals={()=>{}} onSetup={()=>{}} networks={[{chain:'base',chain_id:8453} as NetworkCapability]}/></>;}
createRoot(document.getElementById('root')!).render(<Preview/>);
