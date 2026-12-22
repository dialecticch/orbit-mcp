import {backupHoldsSetup} from './RecoveryBackup';
import {consoleCall,consoleCallRaw,rawJsonField,getSafeSettings,getWatchdogSettings,type OnboardingStatus,type ReviewedBatchIdentity,type ReviewedBatchStatus,type SafeSettings,type WatchdogSettings} from '../api';
import type {SafeScope} from '../console/ownerNavigation';
import {sameScope} from '../console/ownerNavigation';
import type {SetupArtifact,SafeFundingRead,GuardianFundingPlan,SetupProtectionTransport} from './setupIntegration';
import {reviewedMatchesScope,exactExecution,statusMatchesScope} from './setupIntegration';
export interface BalanceResponse {scope:{safe:string;expected_safe:string;expected_chain_id:number;module:string};safe:string;safe_address:string;chain:string;chain_id:number;module:string;block:number;block_hash:string;observed_at:string;data_age_seconds:number;balance_observation:{status:string;universe:string;complete_for_requested_tokens:boolean;/** Tokens this answer could not read; an older Orbit leaves it out. */missing?:{address:string;symbol:string|null}[]};balances:SafeFundingRead['balances'];feeds:SafeFundingRead['feeds'];feed_inventory:{complete:boolean;note:string|null}}
export function validateSetupArtifact(artifact:SetupArtifact,scope:SafeScope,expected?:ReviewedBatchIdentity):SetupArtifact {
 const rootOk=artifact.body.installs_root===true||(artifact.body.installs_root===false&&artifact.body.nothing_to_root===true);
 if(!reviewedMatchesScope(artifact.identity,scope)||!reviewedMatchesScope(artifact.body.reviewed_batch,scope)||artifact.body.reviewed_batch.safe_tx_hash.toLowerCase()!==artifact.identity.safe_tx_hash.toLowerCase()||!rootOk||!artifact.json.trim())throw new Error('The reviewed setup artifact does not match this wallet, chain and root installation.');
 if(expected&&artifact.identity.safe_tx_hash.toLowerCase()!==expected.safe_tx_hash.toLowerCase())throw new Error('A different reviewed transaction was returned. The original reference was preserved.');
 if(JSON.stringify(JSON.parse(artifact.json))!==JSON.stringify(artifact.body.tx_builder_json))throw new Error('Export bytes do not match the saved executable batch.');
 return artifact;
}
export async function generateSetupArtifact(scope:SafeScope):Promise<SetupArtifact> {
 const result=await consoleCallRaw('generate_onboarding_batch',{safe:scope.safe});
 const json=rawJsonField(result.text,'tx_builder_json');
 if(!json||!result.body.reviewed_batch)throw new Error('No exact reviewed root batch was returned. Check preparation before continuing.');
 return validateSetupArtifact({identity:result.body.reviewed_batch,json,body:result.body},scope);
}
/** Orbit keeps good answers for its next attempt; an answer older than this is refused. */
const FUNDING_AGE_MAX_S=90;
export async function readSafeFunding(scope:SafeScope):Promise<SafeFundingRead> {
 const balances=await consoleCall<BalanceResponse>('get_setup_funding_balances',{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId});
 const bound=balances.scope;
 if(!bound||bound.safe!==scope.safe||bound.expected_safe.toLowerCase()!==scope.address.toLowerCase()||bound.expected_chain_id!==scope.chainId||balances.safe!==scope.safe||balances.chain!==scope.chain||balances.chain_id!==scope.chainId||balances.safe_address.toLowerCase()!==scope.address.toLowerCase()||bound.module.toLowerCase()!==balances.module.toLowerCase()||!/^0x[0-9a-f]{40}$/i.test(balances.module))throw new Error('Funding data does not match this wallet and chain.');
 if(!Array.isArray(balances.balances)||!Array.isArray(balances.feeds)||!Number.isSafeInteger(balances.block)||!/^0x[0-9a-f]{64}$/i.test(balances.block_hash)||!Number.isFinite(Date.parse(balances.observed_at))||!(Number.isFinite(balances.data_age_seconds)&&balances.data_age_seconds>=0&&balances.data_age_seconds<=FUNDING_AGE_MAX_S)||balances.balances.some(row=>!/^\d+$/.test(row.raw)))throw new Error('Wallet balances could not be read.');
 const seen=balances.balance_observation,observed=seen?.status==='observed'&&seen.universe==='known_active_feeds_and_root_tokens';
 const available=observed&&seen.complete_for_requested_tokens===true;
 // Named only when Orbit says exactly which ones; an incomplete answer that names none stays "not read" as a whole.
 const missing=observed&&!available&&Array.isArray(seen.missing)?seen.missing.map(t=>({address:t.address,symbol:t.symbol??null})):[];
 return {scope,block:balances.block,available,missing,reason:available?undefined:'Current wallet balances are unavailable. Refresh to retry.',balances:balances.balances,feeds:balances.feeds,feedInventory:{complete:balances.feed_inventory?.complete===true,note:balances.feed_inventory?.note||'The feed inventory could not be verified as complete.'}};

}
export interface ProtectionRead {settings:SafeSettings;watchdog:WatchdogSettings}
export async function readProtection(scope:SafeScope):Promise<ProtectionRead> {
 const [settings,watchdog]=await Promise.all([getSafeSettings(scope.safe),getWatchdogSettings({safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId})]);
 return {settings,watchdog};
}
export function guardianPlanMatches(plan:GuardianFundingPlan,scope:SafeScope):boolean {
 const numeric=[plan.amountBaseUnits,plan.operatorReserveBaseUnits,plan.estimatedFeeBaseUnits];
 return sameScope(plan.scope,scope)&&!!plan.revision&&['already_funded','safe_permission','operator_native','operator_recovery'].includes(plan.route)&&(plan.route!=='operator_recovery'||!!plan.operatorFunding)&&(plan.operatorBalanceBaseUnits===null||/^\d+$/.test(plan.operatorBalanceBaseUnits))&&numeric.every(n=>/^\d+$/.test(n))&&[plan.sourceAddress,plan.guardianAddress].every(a=>/^0x[0-9a-f]{40}$/i.test(a)&&!/^0x0{40}$/i.test(a))&&(!plan.operatorFunding||/^0x[0-9a-f]{40}$/i.test(plan.operatorFunding.address)&&!/^0x0{40}$/i.test(plan.operatorFunding.address)&&/^\d+$/.test(plan.operatorFunding.shortfallBaseUnits));
}
export function protectionReady(scope:SafeScope,status:OnboardingStatus|null,read:ProtectionRead|null):boolean {
 // The completion evidence is the outcome rather than the funding operation record (which stays "pending" when nothing advances
 // it on the mined receipt): a guardian Orbit calls sufficient (it can pay for one pause) with an observed balance, and a live,
 // applied watchdog whose healthy cycle covers this exact Safe and module. Judge what is true on chain, not the record of the
 // transaction. Under the full reserve floor Orbit only advises a top-up and protection stays on, so the floor never blocks; an
 // older Orbit without `sufficient` is still judged against the floor.
 if(!status||!statusMatchesScope(status,scope)||status.protection?.chain!==scope.chain||!read)return false;
 const g=status.protection.guardian,s=read.settings,w=read.watchdog;
 if(s.machine!==scope.safe||s.chain!==scope.chain||s.chain_id!==scope.chainId||s.safe.toLowerCase()!==scope.address.toLowerCase())return false;
 if(!g?.address||g.sufficient===false)return false;
 const observed=s.onchain.guardian.native_balance_wei;
 if(s.onchain.guardian.address?.toLowerCase()!==g.address.toLowerCase()||observed.status!=='observed'||!/^\d+$/.test(observed.value??''))return false;
 if(g.sufficient!==true&&(!/^\d+$/.test(g.floor_base_units??'')||!/^\d+$/.test(g.balance_base_units??'')||BigInt(g.floor_base_units!)<=0n||BigInt(g.balance_base_units!)<BigInt(g.floor_base_units!)||BigInt(observed.value!)<BigInt(g.floor_base_units!)))return false;
 return w.identity.safe===scope.safe&&w.identity.expected_chain_id===scope.chainId&&w.identity.expected_safe.toLowerCase()===scope.address.toLowerCase()&&w.scope.chain_id===scope.chainId&&w.scope.safe.toLowerCase()===scope.address.toLowerCase()&&w.scope.guardian.toLowerCase()===g.address.toLowerCase()&&w.scope.module.toLowerCase()===s.module.toLowerCase()&&w.configured&&w.scope_configured&&w.application==='applied'&&w.process==='live'&&w.healthy&&w.cycle?.healthy===true&&w.covered_safes.some(row=>row.name===scope.safe&&row.chain===scope.chain&&row.safe.toLowerCase()===scope.address.toLowerCase()&&row.module.toLowerCase()===s.module.toLowerCase());
}
/** Finished is about the setup, not about the money: a balance Orbit couldn't read this time doesn't hold it back, as long as
 *  Orbit answered for exactly this wallet and says which ones are missing. */
export function setupReady(scope:SafeScope,status:OnboardingStatus|null,identity:ReviewedBatchIdentity,review:ReviewedBatchStatus|null,funding:SafeFundingRead|null,protection:ProtectionRead|null):boolean {
 if(status?.ownership_not_confirmed===true)return false;
 const p=status?.batch_prerequisites;
 const configOnlyDone=!!status&&p?.configuration_only===true&&p.execution_confirmed===true&&statusMatchesScope(status,scope);
 const rootedDone=exactExecution(review,identity,scope)&&review?.local_root_active===true&&p?.local_root_active===true;
 return (rootedDone||configOnlyDone)&&!(status?.recovery_backup&&backupHoldsSetup(status.recovery_backup))&&!!funding&&sameScope(funding.scope,scope)&&(funding.available||!!funding.missing?.length)&&protectionReady(scope,status,protection);
}
// First things a new user can ask, in their words, matching the starter packages.
/** The Ready suggestions fit whatever the user sent (USDC, WETH or another token); none assumes USDC. */
export const initialPrompts=['What’s in my Orbit wallet right now?','Put what’s in my wallet to work in a vault that fits it','What can you do with the packages I installed?'] as const;
export const promptChain=(chain:string)=>chain==='mainnet'?'Ethereum':chain==='base'?'Base':chain==='hyperevm'?'HyperEVM':chain;
export function bridgePrompt(source:SafeScope,destination:SafeScope,result:Awaited<ReturnType<NonNullable<SetupProtectionTransport['bridgeEligibility']>>>|null,now=Date.now()):string|null {
 if(!result||!sameScope(result.source,source)||!sameScope(result.destination,destination)||!result.canonicalUsdc||!result.routeAvailable||!/^\d+$/.test(result.balanceRaw)||!Number.isInteger(result.decimals)||result.decimals<0||result.decimals>36||Date.parse(result.expiresAt)<=now||!Number.isFinite(Date.parse(result.expiresAt)))return null;
 // The suggested amount follows the balance and does not gate on it. CCTP Standard settles 1:1, and the only refusal that counts is
 // the module's own maxBridgeLossBps on chain, not a number this page invented.
 const unit=10n**BigInt(result.decimals),balance=BigInt(result.balanceRaw);
 if(balance===0n)return null;
 const amount=balance<10n*unit?balance:10n*unit,whole=amount/unit,frac=amount%unit;
 const text=frac===0n?`${whole}`:`${whole}.${frac.toString().padStart(result.decimals,'0').replace(/0+$/,'')}`;
 return `Transfer ${text} USDC from ${promptChain(source.chain)} to ${promptChain(destination.chain)}`;
}
