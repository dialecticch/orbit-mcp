import {describe,it,expect,vi} from 'vitest';
import {consoleCall} from '../api';
import {OrbitSilent,PATIENT_CUT_MS,PATIENT_WAIT_MS,READ_LIMIT_MS,noAnswer} from '../transport';
import {createSetupTransports,setupScope,setupIdentity} from './productionSetupTransport';
import type {SetupContext,GuardianFundingPlan} from './setupIntegration';
const source={safe:'base',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const dest={safe:'eth',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
const context:SetupContext={chain:'mainnet',chainId:1,destination:dest,source,contextRevision:'reviewed-context',returnTo:'manage_networks'};
const scope={chain:'mainnet',chain_id:1,safe:'eth',address:dest.address,module:'0x'+'3'.repeat(40),source_safe:'base',source_address:source.address,source_chain_id:8453};
const id={safe:dest.safe,expected_safe:dest.address,expected_chain_id:1,safe_tx_hash:'0x'+'a'.repeat(64)};
const answer=(value:unknown)=>new Response(JSON.stringify(value),{status:200,headers:{'Content-Type':'application/json'}});
describe('production scoped setup transport',()=>{
 it('parses scoped rail outcomes and rejects foreign or unexplained fields',async()=>{
  const inner={outcome:'not_started',chain:'mainnet',why:'No setup yet'};
  const request=vi.fn().mockResolvedValue(answer({...inner,setup_scope:scope}));
  const {transport}=createSetupTransports('test',request);
  expect(await transport.readRail(context,new AbortController().signal)).toEqual(inner);
  for(const response of [{...inner,setup_scope:{...scope,address:source.address}},{...inner,setup_scope:{...scope,source_address:dest.address}},{...inner,setup_scope:scope,unexpected:true},{...inner,setup_scope:{...scope,unexpected:true}},{...inner}]) {
   request.mockResolvedValue(answer(response));
   await expect(transport.readRail(context,new AbortController().signal)).rejects.toThrow();
  }
 });
 // With no network connection for the chain, Orbit answers 422 not_addressable before any wallet is read (so with no
 // setup_scope). That answer is the network's, shown as is, not a failure ("Could not check").
 it('passes on Orbit\'s not_addressable answer for this network',async()=>{
  const why='Orbit has no network connection set for Ethereum yet, so it can\'t check it. Choose how Orbit connects to Ethereum, then continue.';
  const request=vi.fn().mockResolvedValue(new Response(JSON.stringify({outcome:'not_addressable',chain:'mainnet',why,actor:'user'}),{status:422}));
  const {transport}=createSetupTransports('test',request);
  expect(await transport.readRail(context,new AbortController().signal)).toEqual({outcome:'not_addressable',chain:'mainnet',why,actor:'user'});
  request.mockResolvedValue(new Response(JSON.stringify({outcome:'not_addressable',chain:'base',why,actor:'user'}),{status:422}));
  await expect(transport.readRail(context,new AbortController().signal)).rejects.toThrow();
  request.mockResolvedValue(new Response(JSON.stringify({outcome:'could_not_observe',chain:'mainnet',why:'x',actor:'kit'}),{status:422}));
  await expect(transport.readRail(context,new AbortController().signal)).rejects.toThrow();
 });
 // Setup-scope refusals carry owner_words; those are the words a screen shows, never the technical ones.
 it('a scope refusal reads in Orbit\'s owner words',async()=>{
  const request=vi.fn().mockResolvedValue(new Response(JSON.stringify({error:'Adding Ethereum needs the explicit source Safe: pass source_safe',data:{code:'source_safe_required',owner_words:'Pick the wallet you\'re adding this network to, then continue. Nothing was changed.'}}),{status:400}));
  const {transport}=createSetupTransports('test',request);
  await expect(transport.readLastRun(context)).rejects.toThrow('Pick the wallet you\'re adding this network to, then continue. Nothing was changed.');
 });
 it('gives up on a silent read of the saved setup after the usual limit',async()=>{
  vi.useFakeTimers();
  try{
   const request=vi.fn((_path:string,_init?:RequestInit)=>new Promise<Response>(()=>{})),{transport}=createSetupTransports('test',request as never);
   let ended:unknown;void transport.recoverBatch(context).catch(e=>{ended=e;});
   await vi.advanceTimersByTimeAsync(READ_LIMIT_MS-1);expect(ended).toBeUndefined();
   await vi.advanceTimersByTimeAsync(1);expect(noAnswer(ended)).toBe(true);expect(request.mock.calls[0][1]?.signal?.aborted).toBe(true);
  }finally{vi.useRealTimers();}
 });
 it('stops waiting for a protection plan here and in Settings, and cuts the request only much later',async()=>{
  vi.useFakeTimers();
  try{
   const cuts=(m:ReturnType<typeof silent>)=>m.mock.calls.map(c=>c[1]?.signal?.aborted);
   const silent=()=>vi.fn((_path:string,init?:RequestInit)=>new Promise<Response>((_ok,no)=>init?.signal?.addEventListener('abort',()=>no(init.signal!.reason))));
   const request=silent(),page=silent();vi.stubGlobal('fetch',page);
   let setup:unknown,settings:unknown,fresh:unknown;
   void createSetupTransports('test',request as never).protection.plan(context).catch(e=>{setup=e;});
   void consoleCall('get_protection_plan',{safe:'other'}).catch(e=>{settings=e;});
   void consoleCall('get_funding_plan',{refresh:true}).catch(e=>{fresh=e;});
   await vi.advanceTimersByTimeAsync(30_000);expect(setup).toBeInstanceOf(OrbitSilent);expect(settings).toBeUndefined();
   await vi.advanceTimersByTimeAsync(PATIENT_WAIT_MS-30_000);expect(settings).toBeInstanceOf(OrbitSilent);
   expect([...cuts(request),cuts(page)[0]]).toEqual([false,false]);
   await vi.advanceTimersByTimeAsync(PATIENT_CUT_MS);expect([...cuts(request),cuts(page)[0]]).toEqual([true,true]);
   expect(page.mock.calls[1][1]?.signal).toBeUndefined();expect(fresh).toBeUndefined();
  }finally{vi.unstubAllGlobals();vi.useRealTimers();}
 });
 it('sends nested guarded scope and authenticates no-store reads; rejects foreign responses',async()=>{
  const request=vi.fn().mockResolvedValue(answer({chain:'mainnet',exists:false,setup_scope:scope}));
  const {transport}=createSetupTransports('test',request);
  expect((await transport.readLastRun(context)).exists).toBe(false);
  const [url,options]=request.mock.calls[0];
  expect(JSON.parse(new URL(url,'http://localhost').searchParams.get('setup_scope')!)).toEqual(setupScope(context));
  expect(options.cache).toBe('no-store');expect(options.headers.Authorization).toBe('Bearer test');
  request.mockResolvedValue(answer({chain:'mainnet',exists:false,setup_scope:{...scope,address:source.address}}));
  await expect(transport.readLastRun(context)).rejects.toThrow('another wallet');
 });
 it('never writes RPC settings for an invalid or stale-missing source context',async()=>{
  const request=vi.fn(),{transport}=createSetupTransports('test',request);
  await expect(transport.recordInputs({...context,contextRevision:undefined},{rpcProfile:'public'} as any)).rejects.toThrow('Refresh');
  expect(request).not.toHaveBeenCalled();
 });
 // A mismatch with the source wallet's owners stops recording until the user confirms; once they do, the same answer goes through
 // (Orbit still compares on every record).
 it('throws on an owners mismatch unless the owner confirmed these wallets',async()=>{
  const setup_context={revision:'r2',source:{machine:source.safe,safe:source.address,chain_id:source.chainId},destination:{chain:'mainnet',chain_id:1,machine:dest.safe,safe:dest.address},return_to:{page:'manage_networks'}};
  const mismatch={owners_match_source:false,source_owners:{chain:'base',signers:['0x'+'5'.repeat(40)],threshold:1}};
  const request=vi.fn(async(url:string)=>url.includes('record_rpc_profile')?answer({setup_context}):answer(mismatch));
  const {transport}=createSetupTransports('test',request as never);
  const input={rpcProfile:'public',rpcUrl:'',signers:['0x'+'4'.repeat(40)],threshold:1,tier:'free',preset:'',balanceAnchor:'',hasSafe:false,safeAddress:''};
  await expect(transport.recordInputs(context,input as any)).rejects.toThrow('differ');
  await expect(transport.recordInputs(context,{...input,ownersConfirmed:true} as any)).resolves.toBeUndefined();
 });
 it('keeps reviewed feature revisions and context on the actual runner request',async()=>{
  const request=vi.fn().mockResolvedValue(answer({stopped:'approval'})),{transport}=createSetupTransports('test',request);
  await transport.run(context,{gas_top_up_revision:'gas',erc20_allowlist_revision:'erc'});
  expect(request.mock.calls[0][0]).toBe('/api/console/run_quick_setup');
  expect(JSON.parse(request.mock.calls[0][1].body)).toEqual({chain:'mainnet',...setupIdentity(context),gas_top_up_revision:'gas',erc20_allowlist_revision:'erc'});
 });
 it('recovers byte-exact artifacts without composing, exporting or regenerating',async()=>{
  const json='{\n "chainId": "1", "transactions": []\n}';
  const artifact={identity:id,json,body:{reviewed_batch:id,tx_builder_json:JSON.parse(json)}};
  const request=vi.fn().mockResolvedValue(answer({setup_scope:scope,artifact})),{transport}=createSetupTransports('test',request);
  expect((await transport.recoverBatch(context,id))?.json).toBe(json);
  expect(request).toHaveBeenCalledTimes(1);expect(request.mock.calls[0][1].method).toBe('GET');
  await expect(transport.recoverBatch(context,{...id,expected_chain_id:8453})).rejects.toThrow('another wallet');expect(request).toHaveBeenCalledTimes(1);
 });
 it('does not treat a successful finalization response with inactive local root as completion',async()=>{
  const result=(finalized:boolean)=>answer({content:[{type:'text',text:JSON.stringify({finalization:{finalized}})}]});
  const request=vi.fn().mockResolvedValue(result(false)),{transport}=createSetupTransports('test',request);
  await expect(transport.finalize(context,id)).rejects.toThrow('not yet active');
  request.mockResolvedValue(result(true));await transport.finalize(context,id);
  expect(request.mock.calls.every(([url])=>url==='/api/onboarding/finalize')).toBe(true);
 });
 it('uses the exact protection revision and preserves an uncertain response for passive reconciliation',async()=>{
  const plan:GuardianFundingPlan={scope:dest,revision:id.safe_tx_hash,available:true,reason:'Reviewed',route:'operator_native',sourceAddress:source.address,guardianAddress:'0x'+'4'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'10',operatorBalanceBaseUnits:'100',operatorReserveBaseUnits:'50',estimatedFeeBaseUnits:'2'};
  const request=vi.fn().mockResolvedValue(answer({...plan,available:false,lastEnable:'unknown'})),{protection}=createSetupTransports('test',request);
  await protection.enable(context,plan);
  expect(JSON.parse(request.mock.calls[0][1].body)).toEqual({safe:dest.safe,expected_safe:dest.address,expected_chain_id:1,revision:plan.revision});
  expect(request).toHaveBeenCalledTimes(1);
 });
});

it('RPC recovery sends only the scoped profile update and refuses missing source context',async()=>{
 const request=vi.fn().mockResolvedValue(answer({})),{transport}=createSetupTransports('test',request);
 await transport.recordRpc!(context,{kind:'private',url:'https://rpc.invalid/test'});
 expect(request).toHaveBeenCalledTimes(1);expect(request.mock.calls[0][0]).toBe('/api/console/record_rpc_profile');
 expect(JSON.parse(request.mock.calls[0][1].body)).toEqual({chain:'mainnet',...setupIdentity(context),kind:'private',url:'https://rpc.invalid/test'});
 await expect(transport.recordRpc!({...context,contextRevision:undefined},{kind:'public'})).rejects.toThrow('Refresh');
 expect(request).toHaveBeenCalledTimes(1);
});
// Orbit's protection refusals are typed 4xx answers. The error keeps the HTTP status beside the refusal data, so the page
// recognises a refusal (and shows Orbit's words) instead of "That step did not complete".
it('a protection refusal keeps its status, so the page reads it as Orbit refusing',async()=>{
 const {refusalOf}=await import('./SetupFunding');
 const words='Your agent\'s wallet needs a little more for network fees before protection can turn on. Nothing was sent.';
 const request=vi.fn().mockResolvedValue(new Response(JSON.stringify({error:'refused',data:{code:'protection_agent_wallet_short',owner_words:words,next:'x'}}),{status:409}));
 const {protection}=createSetupTransports('test',request);
 const plan={scope:dest,revision:'r1',available:true,reason:'ready',route:'operator_native',sourceAddress:dest.address,guardianAddress:dest.address,nativeSymbol:'ETH',amountBaseUnits:'1',operatorBalanceBaseUnits:'1',operatorReserveBaseUnits:'1',estimatedFeeBaseUnits:'1'} as GuardianFundingPlan;
 const error=await protection.enable(context,plan).catch((e:unknown)=>e);
 expect((error as {status?:number}).status).toBe(409);
 expect(refusalOf(error,'mainnet')).toEqual({line:words,waiting:false});
});
// #209: Try again on a funded plan whose watchdog didn't start asks Orbit once to start it, with the same revision.
// It refuses a plan without the flag, so it can never stand in for Enable.
it('startAgain sends one enable with the same revision, only for a watchdog that did not start',async()=>{
 const plan={scope:dest,revision:'r7',available:false,lastEnable:'confirmed',watchdog_start_failed:true,reason:'ready',route:'already_funded',sourceAddress:dest.address,guardianAddress:dest.address,nativeSymbol:'ETH',amountBaseUnits:'1',operatorBalanceBaseUnits:'1',operatorReserveBaseUnits:'1',estimatedFeeBaseUnits:'1'} as GuardianFundingPlan;
 const request=vi.fn().mockResolvedValue(answer({...plan,watchdog_start_failed:false})),{protection}=createSetupTransports('test',request);
 await expect(protection.startAgain!(context,{...plan,watchdog_start_failed:false})).rejects.toThrow('Refresh');
 expect(request).not.toHaveBeenCalled();
 await protection.startAgain!(context,plan);
 expect(request).toHaveBeenCalledTimes(1);expect(request.mock.calls[0][0]).toBe('/api/console/enable_guardian_protection');
 expect(JSON.parse(request.mock.calls[0][1].body)).toMatchObject({revision:'r7'});
});
// The network can refuse the payment for the protection wallet's fees. Orbit keeps it open and calls such a plan not
// available: `resend` sends it again, once and for the same revision, and takes no other plan.
describe('resend',()=>{
 const open={scope:dest,revision:'r7',available:false,lastEnable:'pending',lastEnableRevision:'r7',transactionHash:'0x'+'a'.repeat(64),transfer_state:'not_on_network',reason:'pending',route:'operator_native',sourceAddress:source.address,guardianAddress:'0x'+'4'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'1',operatorBalanceBaseUnits:'1',operatorReserveBaseUnits:'1',estimatedFeeBaseUnits:'1'} as unknown as GuardianFundingPlan;
 it.each([['the same plan',open],['a newer plan',{...open,revision:'r8',available:true,lastEnable:'confirmed',transactionHash:undefined}]])('sends one request for an open payment; the answer names %s',async(_what,said)=>{
  const request=vi.fn().mockResolvedValue(answer(said)),{protection}=createSetupTransports('test',request);
  await expect(protection.resend(context,open)).resolves.toBeUndefined();
  expect(request).toHaveBeenCalledTimes(1);expect(request.mock.calls[0][0]).toBe('/api/console/enable_guardian_protection');
  expect(JSON.parse(request.mock.calls[0][1].body)).toEqual({safe:dest.safe,expected_safe:dest.address,expected_chain_id:1,revision:'r7'});
 });
 it.each([
  ['an available plan',{available:true,lastEnable:'none',transactionHash:undefined}],
  ['a payment without a hash',{transactionHash:undefined}],
  ['an unknown outcome',{lastEnable:'unknown'}],
  ['a settled payment',{lastEnable:'confirmed'}],
  ['another wallet',{scope:source}],
 ])('sends nothing for %s',async(_what,more)=>{
  const request=vi.fn(),{protection}=createSetupTransports('test',request);
  await expect(protection.resend(context,{...open,...more} as GuardianFundingPlan)).rejects.toThrow('Refresh');
  expect(request).not.toHaveBeenCalled();
 });
 it('an answer about another wallet is not taken',async()=>{
  const {protection}=createSetupTransports('test',vi.fn().mockResolvedValue(answer({...open,scope:source})));
  await expect(protection.resend(context,open)).rejects.toThrow('unverified');
 });
 it.each([['an open payment',{}],['no payment, but not available',{lastEnable:'none',transactionHash:undefined}],['an unknown outcome',{lastEnable:'unknown',transactionHash:undefined}]])('enable still refuses %s',async(_what,more)=>{
  const request=vi.fn(),{protection}=createSetupTransports('test',request);
  await expect(protection.enable(context,{...open,...more} as GuardianFundingPlan)).rejects.toThrow('Refresh');expect(request).not.toHaveBeenCalled();
 });
});
