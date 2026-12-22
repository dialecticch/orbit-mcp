import {beforeEach,afterEach,describe,it,expect,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {consoleCall,type OnboardingStatus,type ReviewedBatchStatus,type SafeSettings,type WatchdogSettings} from '../api';
import type {SafeScope} from '../console/ownerNavigation';
import type {AddChainContext} from '../console/ownerShellAdapters';
import {exactExecution,type GuardianFundingPlan,type SafeFundingRead,type SetupArtifact,type LiveSetupContext} from './setupIntegration';
import {readSetupStatus} from './useSetupStatus';
import {readSafeFunding,setupReady,protectionReady,guardianPlanMatches,bridgePrompt,validateSetupArtifact,type ProtectionRead} from './setupReads';
import {inheritedInputs,connectionSaved} from './ProductionSetupAdapter';
import {SetupCompletion,GuardianPlanView} from './SetupFunding';
import {SetupReview} from './SetupReview';
import {GatherForm} from './GatherForm';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getModuleSettings:vi.fn()}));
// SetupReview signs pending limits with the user's wallet, so it needs wagmi; none is connected here.
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
const address=(n:string)=>'0x'+n.repeat(40),hash='0x'+'a'.repeat(64);
const scope:SafeScope={safe:'base-test',chain:'base',chainId:8453,address:address('1')};
const target:SafeScope={safe:'eth-test',chain:'mainnet',chainId:1,address:address('2')};
const identity={safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId,safe_tx_hash:hash};
function status():OnboardingStatus{return {safe:scope.safe,quick_setup:{},recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{machine:scope.safe,chain:scope.chain,safe_address:scope.address,local_root_active:true},protection:{ready:true,status:'ready',reason:'verified',chain:scope.chain,guardian:{address:address('3'),balance_base_units:'20',floor_base_units:'10'}}} as OnboardingStatus;}
function review():ReviewedBatchStatus{return {safe:scope.safe,safe_address:scope.address,module:address('4'),chain:scope.chain,chain_id:scope.chainId,safe_tx_hash:hash,reviewed_nonce:1,reviewed_root:hash,execution_status:'confirmed',execution:{transaction_hash:hash,block_number:10,block_hash:hash},execution_postconditions_met:true,postconditions:{root_matches:true,module_enabled:true,operator_active:true},local_root_active:true,next:'Verified'};}
function protection():ProtectionRead{return {settings:{machine:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe:scope.address,module:address('4'),onchain:{guardian:{address:address('3'),native_balance_wei:{status:'observed',value:'20'}}}} as SafeSettings,watchdog:{identity,scope:{chain_id:scope.chainId,safe:scope.address,module:address('4'),guardian:address('3')},configured:true,scope_configured:true,application:'applied',process:'live',healthy:true,cycle:{healthy:true},covered_safes:[{name:scope.safe,chain:scope.chain,safe:scope.address,module:address('4')}]} as unknown as WatchdogSettings};}
const funding:SafeFundingRead={scope,block:10,available:true,balances:[],feeds:[]};
const plan:GuardianFundingPlan={scope,revision:hash,available:true,reason:'Bounded current shortfall',lastEnable:'none',route:'operator_native',sourceAddress:address('5'),guardianAddress:address('3'),nativeSymbol:'ETH',amountBaseUnits:'10',operatorBalanceBaseUnits:'100',operatorReserveBaseUnits:'50',estimatedFeeBaseUnits:'5'};
beforeEach(()=>vi.clearAllMocks());afterEach(()=>vi.unstubAllGlobals());
describe('exact setup and execution evidence',()=>{
 it('requests the named Safe and rejects a different same-chain destination',async()=>{const request=vi.fn().mockResolvedValue(new Response(JSON.stringify(status())));vi.stubGlobal('fetch',request);await readSetupStatus('base','test-token',new AbortController().signal,scope);expect(JSON.parse(request.mock.calls[0][1].body)).toEqual({safe:scope.safe});request.mockResolvedValue(new Response(JSON.stringify({...status(),safe:'other'})));await expect(readSetupStatus('base','test-token',new AbortController().signal,scope)).rejects.toThrow('another wallet');});
 it('refuses missing backup status instead of treating it as saved',async()=>{vi.stubGlobal('fetch',vi.fn().mockResolvedValue(new Response(JSON.stringify({...status(),recovery_backup:undefined}))));await expect(readSetupStatus('base','test-token',new AbortController().signal,scope)).rejects.toThrow('backup status');});
 it('separates exact execution from pending signatures, another hash and local activation',()=>{expect(exactExecution(review(),identity,scope)).toBe(true);for(const changes of [{execution_status:'pending'},{execution_status:'not_observed'},{execution:null},{safe_tx_hash:'0x'+'b'.repeat(64)},{safe_address:target.address},{safe:'other'},{chain_id:1},{execution_postconditions_met:false},{postconditions:{root_matches:false,module_enabled:true,operator_active:true}}])expect(exactExecution({...review(),...changes} as ReviewedBatchStatus,identity,scope)).toBe(false);const unactivated={...review(),local_root_active:false};expect(exactExecution(unactivated,identity,scope)).toBe(true);expect(setupReady(scope,status(),identity,unactivated,funding,protection())).toBe(false);});
 it('preserves original executable bytes and refuses a different review or document',()=>{const body={reviewed_batch:identity,tx_builder_json:{chainId:'8453',transactions:[]},installs_root:true};const artifact:SetupArtifact={identity,body,json:JSON.stringify(body.tx_builder_json,null,2)};expect(validateSetupArtifact(artifact,scope,identity).json).toBe(artifact.json);expect(()=>validateSetupArtifact(artifact,target)).toThrow();expect(()=>validateSetupArtifact(artifact,scope,{...identity,safe_tx_hash:'0x'+'b'.repeat(64)})).toThrow('different');expect(()=>validateSetupArtifact({...artifact,json:'{}'},scope)).toThrow('Export bytes');});
 it('accepts a configuration-only batch that installs no root',()=>{const body={reviewed_batch:identity,tx_builder_json:{chainId:'1',transactions:[]},installs_root:false,nothing_to_root:true};const artifact:SetupArtifact={identity,body,json:JSON.stringify(body.tx_builder_json,null,2)};expect(validateSetupArtifact(artifact,scope,identity).json).toBe(artifact.json);expect(()=>validateSetupArtifact({...artifact,body:{...body,nothing_to_root:false}},scope,identity)).toThrow('root installation');});
 // An unsaved backup that Orbit asks for after setup doesn't hold the finished screen; an older Orbit's does.
 it('an unsaved backup holds the finished screen only while Orbit says it blocks',()=>{
  const ready=status();
  const configOnly={...ready,batch_prerequisites:{...ready.batch_prerequisites!,local_root_active:false,configuration_only:true,execution_confirmed:true}};
  const unrooted={...review(),local_root_active:false,postconditions:{root_matches:false,module_enabled:true,operator_active:true},execution_postconditions_met:true};
  const unsaved={required:true,saved_by_user:false};
  expect(setupReady(scope,{...configOnly,recovery_backup:{...unsaved,blocks_setup:false,ask_after_setup:true}},identity,unrooted,funding,protection())).toBe(true);
  expect(setupReady(scope,{...configOnly,recovery_backup:unsaved},identity,unrooted,funding,protection())).toBe(false);
 });
 it('completes configuration-only setup from module execution, not a local rootfile',()=>{
  const ready=status();
  const configOnly={...ready,batch_prerequisites:{...ready.batch_prerequisites!,local_root_active:false,configuration_only:true,execution_confirmed:true}};
  const unrooted={...review(),local_root_active:false,postconditions:{root_matches:false,module_enabled:true,operator_active:true},execution_postconditions_met:true};
  expect(setupReady(scope,configOnly,identity,unrooted,funding,protection())).toBe(true);
  expect(setupReady(scope,{...configOnly,batch_prerequisites:{...configOnly.batch_prerequisites!,execution_confirmed:false}},identity,unrooted,funding,protection())).toBe(false);
 });
});
describe('observed funding and protection',()=>{
 it('reads bound current balances independently of valuation warnings and partial feed coverage',async()=>{
  const value={scope:{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId,module:address('4')},safe:scope.safe,safe_address:scope.address,chain:scope.chain,chain_id:scope.chainId,module:address('4'),block:123,block_hash:hash,observed_at:new Date().toISOString(),data_age_seconds:0,balance_observation:{status:'observed',universe:'known_active_feeds_and_root_tokens',complete_for_requested_tokens:true},balances:[{address:address('6'),symbol:'USDC',decimals:6,raw:'0',amount:'0'}],feeds:[{address:address('6'),symbol:'USDC'},{address:address('7'),symbol:null}],feed_inventory:{complete:false,note:'Historical feed coverage unavailable'},warnings:['Unrelated position valuation unavailable']};
  vi.mocked(consoleCall).mockResolvedValue(value);const actual=await readSafeFunding(scope);
  expect(consoleCall).toHaveBeenCalledWith('get_setup_funding_balances',{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId});expect(actual.available).toBe(true);expect(actual.feeds).toEqual(value.feeds);expect(actual.feedInventory?.complete).toBe(false);expect(setupReady(scope,status(),identity,review(),actual,protection())).toBe(true);
  vi.mocked(consoleCall).mockResolvedValue({...value,balance_observation:{...value.balance_observation,complete_for_requested_tokens:false}});expect((await readSafeFunding(scope)).available).toBe(false);
  vi.mocked(consoleCall).mockResolvedValue({...value,safe:'foreign'});await expect(readSafeFunding(scope)).rejects.toThrow('does not match');
  vi.mocked(consoleCall).mockResolvedValue({...value,balances:[{...value.balances[0],raw:'unknown'}]});await expect(readSafeFunding(scope)).rejects.toThrow('could not be read');
  vi.mocked(consoleCall).mockRejectedValue(new Error('Balance unavailable'));await expect(readSafeFunding(scope)).rejects.toThrow('Balance unavailable');
 });
 const answer=(over:Record<string,unknown>={},observation:Record<string,unknown>={})=>({scope:{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId,module:address('4')},safe:scope.safe,safe_address:scope.address,chain:scope.chain,chain_id:scope.chainId,module:address('4'),block:123,block_hash:hash,observed_at:new Date().toISOString(),data_age_seconds:0,balance_observation:{status:'observed',universe:'known_active_feeds_and_root_tokens',complete_for_requested_tokens:true,missing:[],...observation},balances:[],feeds:[],feed_inventory:{complete:true,note:null},...over});
 const unread={complete_for_requested_tokens:false,missing:[{address:address('7'),symbol:'WETH',reason:'the network was busy'}]};
 it('one unread balance is named and does not hold the setup back',async()=>{
  vi.mocked(consoleCall).mockResolvedValue(answer({},unread));const read=await readSafeFunding(scope);
  expect(read.available).toBe(false);expect(read.missing).toEqual([{address:address('7'),symbol:'WETH'}]);
  expect(setupReady(scope,status(),identity,review(),read,protection())).toBe(true);
  // Everything else still decides: another wallet, protection, and a setup that isn't this wallet's own executed one.
  expect(setupReady({...scope,address:address('9')},status(),identity,review(),read,protection())).toBe(false);
  expect(setupReady(scope,status(),identity,review(),read,null)).toBe(false);
  expect(setupReady(scope,status(),identity,null,read,protection())).toBe(false);
 });
 it('an answer that fails, or is incomplete without saying what is missing, finishes nothing',async()=>{
  for(const missing of [[],undefined]){vi.mocked(consoleCall).mockResolvedValue(answer({},{...unread,missing}));expect(setupReady(scope,status(),identity,review(),await readSafeFunding(scope),protection())).toBe(false);}
  vi.mocked(consoleCall).mockResolvedValue(answer({},{...unread,status:'failed'}));expect(setupReady(scope,status(),identity,review(),await readSafeFunding(scope),protection())).toBe(false);
  vi.mocked(consoleCall).mockRejectedValue(new Error('Balance unavailable'));await expect(readSafeFunding(scope)).rejects.toThrow('Balance unavailable');
  expect(setupReady(scope,status(),identity,review(),null,protection())).toBe(false);
 });
 it('takes balances up to 90 seconds old and none older',async()=>{
  for(const age of [0,1,90]){vi.mocked(consoleCall).mockResolvedValue(answer({data_age_seconds:age}));expect((await readSafeFunding(scope)).available).toBe(true);}
  for(const age of [91,-1,undefined,null,'5x']){vi.mocked(consoleCall).mockResolvedValue(answer({data_age_seconds:age}));await expect(readSafeFunding(scope)).rejects.toThrow('could not be read');}
 });
 it('a wallet that is not confirmed as the user’s is never finished',()=>{expect(setupReady(scope,{...status(),ownership_not_confirmed:true},identity,review(),funding,protection())).toBe(false);expect(setupReady(scope,{...status(),ownership_not_confirmed:false},identity,review(),funding,protection())).toBe(true);});
 it('permits known zero assets but never unknown funding, missing backup or partial protection',()=>{expect(setupReady(scope,status(),identity,review(),funding,protection())).toBe(true);expect(setupReady(scope,status(),identity,review(),{...funding,available:false},protection())).toBe(false);expect(setupReady(scope,status(),identity,review(),null,protection())).toBe(false);expect(setupReady(scope,{...status(),recovery_backup:{required:true,saved_by_user:false}},identity,review(),funding,protection())).toBe(false);expect(setupReady(scope,status(),identity,review(),funding,null)).toBe(false);});
 /**
  * The completion card waits on the outcome, not on the guardian funding operation record (which stays "pending" when nothing
  * advances it on the mined receipt); every outcome check below still refuses.
  */
 it('reads the outcome rather than the operation record, and still refuses every unfunded or uncovered case',()=>{
  const stuck={...status(),protection:{...status().protection!,ready:false}};
  expect(protectionReady(scope,stuck,protection())).toBe(true);
  // …but the guardian's own balance and the watchdog's coverage still decide.
  for(const alter of [(p:ProtectionRead)=>p.settings.onchain.guardian.native_balance_wei={status:'observed',value:'1',reason:null},(p:ProtectionRead)=>p.watchdog.cycle=null]){
   const p=protection();alter(p);
   expect(protectionReady(scope,stuck,p)).toBe(false);
  }
  // A protection block for another chain is still not this Safe's evidence.
  expect(protectionReady(scope,{...status(),protection:{...status().protection!,chain:'mainnet'}},protection())).toBe(false);
 });
 /*
  * Orbit's own `sufficient` (the guardian can pay for one pause) decides, not the full reserve floor: under the floor Orbit only
  * advises a top-up and protection stays on, and the protection plan answers already_funded, so nothing would ever lift it.
  */
 it('a guardian just under its reserve floor proceeds when Orbit says it is sufficient',()=>{
  const below={...status(),protection:{...status().protection!,guardian:{address:address('3'),balance_base_units:'752302552500000',floor_base_units:'754605105000000',sufficient:true,low:false,reserve_advisory:'Your guardian can still pay for a pause, but its gas is below the usual reserve. A small top-up is advised; protection stays on.'}}} as OnboardingStatus;
  const observed=(p:ProtectionRead)=>{p.settings.onchain.guardian.native_balance_wei={status:'observed',value:'752302552500000',reason:null};return p;};
  expect(protectionReady(scope,below,observed(protection()))).toBe(true);
  expect(setupReady(scope,below,identity,review(),funding,observed(protection()))).toBe(true);
  // The watchdog and an observed guardian balance still decide.
  const q=observed(protection());q.watchdog.cycle=null;
  expect(protectionReady(scope,below,q)).toBe(false);
  const unread=protection();unread.settings.onchain.guardian.native_balance_wei={status:'unknown',value:null,reason:'rpc'};
  expect(protectionReady(scope,below,unread)).toBe(false);
 });
 it('a guardian Orbit calls insufficient never proceeds, even at its floor',()=>{
  const short={...status(),protection:{...status().protection!,guardian:{address:address('3'),balance_base_units:'20',floor_base_units:'10',sufficient:false}}} as OnboardingStatus;
  expect(protectionReady(scope,short,protection())).toBe(false);
 });
 it('requires a funded guardian and live applied watchdog covering this exact module',()=>{for(const alter of [(p:ProtectionRead)=>p.watchdog.healthy=false,(p:ProtectionRead)=>p.watchdog.application='unverified',(p:ProtectionRead)=>p.watchdog.process='unknown',(p:ProtectionRead)=>p.watchdog.cycle=null,(p:ProtectionRead)=>p.watchdog.covered_safes=[],(p:ProtectionRead)=>p.watchdog.covered_safes[0].module=address('9'),(p:ProtectionRead)=>p.watchdog.scope.safe=target.address,(p:ProtectionRead)=>p.settings.onchain.guardian.native_balance_wei={status:'observed',value:'9',reason:null}]){const p=protection();alter(p);expect(protectionReady(scope,status(),p)).toBe(false);}expect(protectionReady(scope,status(),protection())).toBe(true);});
 it('validates exact plan amounts and actionable recovery recipients',()=>{expect(guardianPlanMatches(plan,scope)).toBe(true);for(const change of [{scope:target},{amountBaseUnits:'unknown'},{sourceAddress:address('0')},{operatorBalanceBaseUnits:'-1'},{route:'operator_recovery'},{operatorFunding:{address:address('0'),shortfallBaseUnits:'20'}}])expect(guardianPlanMatches({...plan,...change} as GuardianFundingPlan,scope)).toBe(false);});
 it('every protection state has exactly one primary: unavailable plan disables Enable, pending and missing plans offer Check again, funded and recovery paths stay honest',()=>{
  const props={busy:false,pending:false,onEnable:vi.fn(),onCheck:vi.fn()};
  const primaries=(html:string)=>html.match(/<button class="wz-primary"[^>]*>[^<]*<\/button>/g)??[];
  const unavailable=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...plan,available:false}}/>);
  expect(unavailable).toMatch(/<button class="wz-primary" disabled="">Approve and turn on protection<\/button>/);expect(unavailable).toContain('Turn on protection.');expect(unavailable).not.toContain('"warn"');
  for(const value of [{...plan,lastEnable:'unknown' as const},{...plan,lastEnable:'pending' as const}]){const html=renderToStaticMarkup(<GuardianPlanView {...props} plan={value}/>);expect(html).toContain('still being confirmed');expect(primaries(html)).toEqual(['<button class="wz-primary">Check again</button>']);expect(html).not.toContain('>Turn on protection</button>');expect(html).not.toContain('reconciled');}
  const missing=renderToStaticMarkup(<GuardianPlanView {...props} plan={null}/>);expect(primaries(missing)).toEqual(['<button class="wz-primary">Check again</button>']);
  const refused=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...plan,lastEnable:'refused'}}/>);/* A retry shows the plan and asks for Approve; a refusal this page didn't see (protection was on, then the guardian ran out) never claims a failed attempt. */expect(refused).not.toContain('wasn’t turned on last time');expect(refused).toContain('Your protection wallet needs a little for network fees to keep protecting your wallet.');expect(renderToStaticMarkup(<GuardianPlanView {...props} attemptedHere plan={{...plan,lastEnable:'refused'}}/>)).toContain('Protection wasn’t turned on last time. Nothing was sent.');expect(refused).toContain('will be sent from');expect(primaries(refused)).toEqual(['<button class="wz-primary">Approve and turn on protection</button>']);
  const funded=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...plan,route:'already_funded'}}/>);expect(funded).toContain('It already has enough.');expect(funded).toContain('<dl class="wz-decision-summary">');expect(funded).not.toContain('readable-details');expect(funded).not.toContain('<details');/* rc.2: an already-funded plan sends nothing, so no 0 ETH reserve or fee lines. */expect(funded).not.toContain('Kept in your agent’s wallet');expect(funded).not.toContain('Estimated network fee');
  const native=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...plan,route:'operator_native'}}/>);/* Both addresses on the protect screen are plain text, shown alike: no explorer link. */expect(native).not.toContain('wz-explorer-address');expect(native).not.toContain('<a ');expect(native).toContain(plan.sourceAddress);expect(native).toContain(plan.guardianAddress);expect(native).toContain('will be sent from your agent’s wallet.');
  const recovery=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...plan,route:'operator_recovery',operatorFunding:{address:address('5'),shortfallBaseUnits:'20'}}}/>);expect(recovery).toContain(address('5'));expect(recovery).toContain('then turn on protection');expect(props.onEnable).not.toHaveBeenCalled();
 });
 it('a protection status without a backend action renders its own headline, one sentence and one primary, and never the daemon error',()=>{
  const props={busy:false,pending:false,onEnable:vi.fn(),onCheck:vi.fn(),onOpenConsole:vi.fn()};
  const unverified=renderToStaticMarkup(<GuardianPlanView {...props} plan={plan} protectionStatus="watchdog_unverified"/>);
  expect(unverified).toContain('Protection is running but hasn’t reported yet.');expect(unverified).toContain('Nothing is started twice.');expect(unverified).toContain('<button class="wz-primary">Check again</button>');expect(unverified).not.toContain('>Turn on protection</button>');
  expect(unverified).not.toContain('-32602');expect(unverified).not.toContain('Technical details');
  const unknown=renderToStaticMarkup(<GuardianPlanView {...props} plan={plan} protectionStatus="unknown"/>);expect(unknown).toContain('Your protection wallet’s balance couldn’t be read.');expect(unknown).toContain('<button class="wz-primary">Check again</button>');
  // Orbit's own reason for an unknown status is the sentence; without one, the fallback.
  expect(unknown).toContain('Check again in a moment.');
  const busy=renderToStaticMarkup(<GuardianPlanView {...props} plan={plan} protectionStatus="unknown" protectionReason="Orbit couldn’t check protection just now."/>);
  expect(busy).toContain('<h2 class="wz-h">Orbit couldn’t check protection just now.</h2>');expect(busy).not.toContain('Check again in a moment.');expect(busy).not.toContain('Your protection wallet’s balance couldn’t be read.');expect(busy).toContain('<button class="wz-primary">Check again</button>');
  const host=renderToStaticMarkup(<GuardianPlanView {...props} plan={plan} protectionStatus="unsupported_host"/>);expect(host).toContain('Protection can’t run on this computer.');expect(host).toContain('<button class="wz-primary">Open console</button>');
  const funding=renderToStaticMarkup(<GuardianPlanView {...props} plan={plan} protectionStatus="needs_funding"/>);expect(funding).toContain('>Approve and turn on protection</button>');
 });
});
describe('shared add-chain and completion presentation',()=>{
 const context:AddChainContext={revision:hash,source:{machine:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe:scope.address,owners:[address('6')],threshold:1,owner_provenance:'Saved setup inputs',current_verified:false},destination:{chain:target.chain,chain_id:target.chainId,machine:target.safe,safe:target.address,resume_status:'saved',current_verified:false},return_to:{page:'manage_networks',source_machine:scope.safe,source_chain_id:scope.chainId,source_safe:scope.address}};
 // Owners Orbit read from the source wallet on chain are copied without a review; a failed read keeps it.
 it('copies the owners Orbit read on chain, and keeps the review when it could not',()=>{
  const copied={...context,copied_owners:{from_safe:'base-safe',from_chain:'base',owners:[address('8'),address('9')],threshold:2,read_from_chain:true,provenance:'chain'},inheritance_requires_review:false};
  expect(inheritedInputs(copied)).toMatchObject({owners:[address('8'),address('9')],threshold:2,copied:true});
  expect(inheritedInputs({...copied,copied_owners:{...copied.copied_owners,read_from_chain:false}})?.copied).toBeFalsy();
  expect(inheritedInputs(context)?.copied).toBeFalsy();
 });
 it('prefills saved destination owners before source provenance and requires explicit submission',()=>{expect(inheritedInputs(context)?.owners).toEqual([address('6')]);const destinationSaved={...context,destination:{...context.destination,recorded_inputs:{signers:[address('7')],threshold:1}}};expect(inheritedInputs(destinationSaved)?.owners).toEqual([address('7')]);expect(inheritedInputs({...context,source:{...context.source,threshold:2}})).toBeUndefined();const submit=vi.fn();const html=renderToStaticMarkup(<GatherForm chain="mainnet" paymentModes={['operator_pays']} presets={{unavailable:'not loaded'}} inherited={inheritedInputs(context)} onSubmit={submit}/>);expect(html).toContain('Which address will own your Orbit wallet?');expect(html).toContain('data-question="owners"');expect(html).toContain('These owner addresses come from your Orbit wallet on');expect(html).not.toMatch(/approval key/i);expect(html).not.toContain('provenance');expect(submit).not.toHaveBeenCalled();});
 it('renders the static initial prompts (N-P2: three, none tied to a token) and one only with verified source USDC eligibility',()=>{const navigate=vi.fn(),add=vi.fn();const html=renderToStaticMarkup(<SetupCompletion scope={scope} prompt={null} navigate={navigate} onAddChain={add}/>);expect((html.match(/setup-prompt-copy/g)||[])).toHaveLength(3);expect(html).toContain('Your Orbit is ready.');expect(html).toContain('Permissions active');expect(html).not.toContain('Protection on');expect(renderToStaticMarkup(<SetupCompletion scope={scope} prompt={null} navigate={navigate} onAddChain={add} protectionOn/>)).toContain('Protection on');expect(html).not.toContain('local root');const eligible={source:scope,destination:target,canonicalUsdc:true,routeAvailable:true,balanceRaw:'10000000',decimals:6,expiresAt:'2030-01-01T00:00:00Z'};const prompt=bridgePrompt(scope,target,eligible,0);expect(prompt).toBe('Transfer 10 USDC from Base to Ethereum');const added=renderToStaticMarkup(<SetupCompletion scope={target} source={scope} prompt={prompt} navigate={navigate} onAddChain={add}/>);expect((added.match(/setup-prompt-copy/g)||[])).toHaveLength(1);expect(added).toContain('is added.');expect(navigate).not.toHaveBeenCalled();expect(add).not.toHaveBeenCalled();for(const change of [{source:target},{destination:scope},{canonicalUsdc:false},{routeAvailable:false},{balanceRaw:'0'},{expiresAt:'invalid'},{expiresAt:'1970-01-01T00:00:00Z'}])expect(bridgePrompt(scope,target,{...eligible,...change},0)).toBeNull();
 // A balance under 10 USDC is an amount, not a closed route: the prompt follows what the Safe holds instead of disappearing.
 expect(bridgePrompt(scope,target,{...eligible,balanceRaw:'9999999'},0)).toBe('Transfer 9.999999 USDC from Base to Ethereum');
 expect(bridgePrompt(scope,target,{...eligible,balanceRaw:'1000000'},0)).toBe('Transfer 1 USDC from Base to Ethereum');
 expect(bridgePrompt(scope,target,{...eligible,balanceRaw:'1'},0)).toBe('Transfer 0.000001 USDC from Base to Ethereum');
 expect(bridgePrompt(scope,target,{...eligible,balanceRaw:'50000000'},0)).toBe('Transfer 10 USDC from Base to Ethereum');});
 it('opening an existing review exposes recovery without generation or proposal',()=>{const live={readiness:null,registrationUnknown:false,running:false,canRun:false,awaitingConfirmation:false,recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;const html=renderToStaticMarkup(<SetupReview context={{chain:'base',chainId:8453,destination:scope}} identity={identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);expect(html).toContain('The reviewed transaction is on record');expect(html).toContain('its export file is unavailable');expect(html).not.toContain('Review setup batch');expect(consoleCall).not.toHaveBeenCalled();});
});

// The add-chain header carries no technical "Settings provenance" row; where the prefilled owners came from is said once, in plain words, on the owners question.
describe('add-chain header',()=>{
 it('has no technical provenance row',async()=>{
  const {readFileSync}=await import('node:fs');
  const source=readFileSync(new URL('./ProductionSetupAdapter.tsx',import.meta.url),'utf8');
  expect(source).not.toContain('Settings provenance');
  expect(source).not.toContain('destination review required');
 });
});
describe('adding a network Orbit already connects to',()=>{
 const context=(rpc_status?:string)=>({revision:'r',source:{machine:'base-test',chain:'base',chain_id:8453,safe:address('1'),owners:[address('2')],threshold:1,owner_provenance:'',current_verified:true},destination:{chain:'hyperevm',chain_id:999,machine:null,safe:null,resume_status:'not_started',current_verified:false,...(rpc_status?{rpc_status}:{})},return_to:{page:'manage_networks' as const,source_machine:'base-test',source_chain_id:8453,source_safe:address('1')}});
 it('reads a saved connection from Orbit’s add-network context only',()=>{
  expect(connectionSaved(context('configured_unverified'))).toBe(true);
  expect(connectionSaved(context('missing'))).toBe(false);
  expect(connectionSaved(context())).toBe(false);
  expect(connectionSaved(null)).toBe(false);
 });
});
