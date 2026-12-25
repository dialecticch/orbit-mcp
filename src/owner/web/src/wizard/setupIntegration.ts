import type {ClosePayment,EarlierTopUp,WaitingForTopUp} from './openTransfer';
import type {ServedPresets} from './presets';
import type {ReactNode} from 'react';
import type {BatchPrerequisites,OnboardingStatus,ReviewedBatchIdentity,ReviewedBatchStatus,NetworkCapability} from '../api';
import type {SafeScope,OwnerRoute} from '../console/ownerNavigation';
import type {AddChainContext} from '../console/ownerShellAdapters';
import type {GatherSubmission} from './GatherForm';
import type {Envelope,PreparationCause,SetupReport} from './envelope';
import type {ServiceFault,WizardState} from './types';
import type {GasStatus} from './GasTopUp';
import type {AllowlistStatus} from './Erc20Allowlist';
export interface SetupContext {
 chain:string;chainId:number;destination?:SafeScope;source?:SafeScope;contextRevision?:string;
 returnTo?:'manage_networks'|'onboarding_completion';
}
export interface SetupRevisions {gas_top_up_revision?:string;erc20_allowlist_revision?:string;perp_market_revision?:string;
 /** The user started this run (a click or their stored go-ahead); Orbit requires it to start a first setup. */ owner_started?:boolean}
export interface LastSetupRequest {chain:string;exists:boolean;stopped?:string|null;stopped_state?:string|null;send_dropped?:boolean|null;send_replaced?:boolean|null;
 /** For a failed send, whether the operator has an unmined transaction (null: unreadable). */
 send_pending?:boolean|null}
/** Bind these hooks to actual guarded backend APIs. These are adapter contracts, not wire DTOs. */
export interface ScopedSetupTransport {
 readRail:(context:SetupContext,signal:AbortSignal)=>Promise<Envelope>;
 readLastRun:(context:SetupContext,signal?:AbortSignal)=>Promise<LastSetupRequest>;
 run:(context:SetupContext,revisions:SetupRevisions)=>Promise<SetupReport>;
 recordInputs:(context:SetupContext,input:GatherSubmission)=>Promise<void>;
 recordRpc?:(context:SetupContext,profile:import('./RpcRecovery').RpcProfile)=>Promise<void>;
 /** The answer may list paid packages still waiting for an access code's grant. */
 selectPackages:(context:SetupContext,packageIds:string[])=>Promise<PackageSelectionAnswer|void>;
 selectTransport:(context:SetupContext,transport:'safe_service'|'owner_export')=>Promise<void>;
 /** Set aside the waiting first-setup batch that can't run (Orbit refuses when that isn't safe). */
 discardBatch?:(context:SetupContext)=>Promise<void>;
 /** Return the server's exact generated document and original tx_builder_json bytes. Never regenerate a pending batch. */
 recoverBatch:(context:SetupContext,identity?:ReviewedBatchIdentity)=>Promise<SetupArtifact|null>;
 finalize:(context:SetupContext,identity:ReviewedBatchIdentity)=>Promise<void>;
}
/** What select_setup_packages answers, as far as the page reads it. */
export interface PackageSelectionAnswer {paid_access_pending?:{package_id:string;name:string}[]|null;paid_access_pending_words?:string|null}
/** The wallet exists once it is deployed; its module counts as made when done, or skipped because it is created
 *  inside the setup the user approves. */
export function walletCreated(stages:{id:string;status:{kind:string}}[]|null|undefined):boolean{
 const kind=(id:string)=>stages?.find(s=>s.id===id)?.status.kind;
 return kind('safe_deployed')==='done'&&['done','skipped'].includes(kind('module_deployed')??'');
}
export interface SetupEffectReview {
 /** Every selected package the batch grants; `required` marks the network's own. */
 packages:{id:string;name:string;version:string;required?:boolean}[];
 calls:{to:string;sig:string;args:string[];summary:string;protocol?:string}[];
 permissions:{position_id:string;description:string;instruction_key:string;source:string;vars:Record<string,string>}[]|null;
 operator:string|null;guardian:string|null;
 /** Where the protection wallet is kept: this computer by default. Older saved reviews lack it. */
 guardian_kept?:'this_computer'|'another_device'|null;
 /** The Orbit module this batch configures Older saved reviews lack it: then no call on it gets a friendly label. */
 module?:string|null;
}
export interface SetupArtifact {
 identity:ReviewedBatchIdentity;json:string;body:{reviewed_batch:ReviewedBatchIdentity;tx_builder_json:unknown;
 effect_review?:SetupEffectReview;
 primary_action?:{label?:string;url?:string|null;owner_export_url?:string|null;navigation?:string;completion?:string};
 review?:{section:string;rows:{label:string;value:string}[];caps_source:string}|null;
 calls?:unknown[];sim?:unknown;installs_root?:boolean;nothing_to_root?:boolean;omitted?:unknown;requirements_dropped?:unknown;next?:unknown;
 /** The settings this batch's signature also approves (components/SettingsApproval). */
 settings_review?:unknown};
}
export interface SafeFundingRead {
 scope:SafeScope;block:number;available:boolean;reason?:string;balances:{address:string;symbol:string|null;decimals:number|null;raw:string;amount:string}[];
 feeds:{address:string;symbol:string|null}[];
 feedInventory?:{complete:boolean;note:string};
 /** Tokens Orbit asked for and couldn't read this time. They are not in `balances`: unknown, never zero. */
 missing?:{address:string;symbol:string|null}[];
}
/** View model supplied by the planner; revision and exact amounts remain opaque backend facts. */
export interface GuardianFundingPlan {
 scope:SafeScope;revision:string;available:boolean;reason:string;
 lastEnable?:'none'|'pending'|'unknown'|'confirmed'|'watchdog_start_failed'|'refused';
 /** Exact plan revision whose durable enable request the planner reconciled. */
 lastEnableRevision?:string;
 /** The transfer that pays the guardian's fees, once sent while `lastEnable` is pending. */
 transactionHash?:string;
 /** What Orbit knows about that transfer, only while `lastEnable` is pending: the network has it, the network provably doesn't
  *  know it, or neither is certain. An Orbit that doesn't say counts as `unconfirmed`. */
 transfer_state?:'not_on_network'|'on_network'|'unconfirmed';
 /** Why nothing further must be approved for the guardian's gas, or null when it isn't covered. The
  *  page turns protection on by itself ONLY for "setup_permission" or "nothing_to_send"; "spending_plan" means the
  *  approved spending plan pays (run it first; enable would refuse), and null/absent means not covered. */
 already_approved_by?:'setup_permission'|'nothing_to_send'|'spending_plan'|'setup_approval'|null;
 /** Fees moved past what the setup approval covered; the explicit step is back. */
 outside_setup_approval?:boolean;
 /** The figures in plain words with the network's unit ("0.000751 ETH"), rounded up. */
 plain?:{amount?:string;estimatedFee?:string;operatorReserve?:string;fundingCap?:string;/** The most this approval can send. */ atMost?:string|null;shortfall?:string}|null;
 route:'already_funded'|'safe_permission'|'operator_native'|'operator_recovery';
 sourceAddress:string;guardianAddress:string;nativeSymbol:string;amountBaseUnits:string;
 operatorBalanceBaseUnits:string|null;operatorReserveBaseUnits:string;estimatedFeeBaseUnits:string;
 conversion?:{asset:string;amount:string}|null;
 operatorFunding?:{address:string;shortfallBaseUnits:string};
 /** Unix seconds after which Orbit no longer sends this plan; a re-read gives the current one. */
 expires_at?:number;
 /** The protection wallet was funded but its watchdog didn’t start. Nothing is waiting: the page stops
  *  "Finishing your setup." and offers one Try again. */
 watchdog_start_failed?:boolean;
 /** The payment to the protection wallet still isn't confirmed, and Orbit no longer checks for it by itself. `reason` says
  *  so in Orbit's words; `lastEnable` stays pending or unknown. Absent on an earlier Orbit. */
 start_checks_ended?:boolean;
 /** Another action of the person went ahead of this payment, protection is off and Orbit waits for the network. It never
  *  sends this payment again; `reason` says so. */
 payment_waits?:boolean;
 /** A network connection doesn't answer, so an open payment can't end. With `payment_waits` the same words are in `reason`. */
 connections_silent?:{names?:string[];words:string}|null;
 /** Orbit's offer of a new payment in place of this plan's open one, a whole plan of its own (see `shownPlan`). */
 offer?:GuardianFundingPlan|null;
 /** Set by the page on such an offer, never by Orbit. */
 offered?:boolean;
 /** An open payment that isn't needed any more, and where closing it stands. */
 close_payment?:ClosePayment|null;
 /** The payment this one takes the place of; Orbit's words name the earlier amount. */
 replaces?:{revision:string;amount:string;amountBaseUnits:string;words:string}|null;
 /** To show before the owner approves a plan that pays: what happens to the payment when it isn't needed any more. */
 closing?:string;
 /** Orbit goes on by itself once an earlier top-up has settled (see `topUpWaitWords`). */
 waiting_for_top_up?:WaitingForTopUp|null;
 /** An earlier top-up that can still arrive (see `earlierTopUpWords`). */
 earlier_top_up?:EarlierTopUp|null;
 /** Protection was started with what the protection wallet held; the earlier payment is still open. */
 payment_open?:boolean;
}
export interface SetupProtectionTransport {
 plan:(context:SetupContext)=>Promise<GuardianFundingPlan>;
 enable:(context:SetupContext,plan:GuardianFundingPlan)=>Promise<void>;
 /** Send the plan's open payment again (`openTransfer`), for the same revision. Orbit calls no plan with an open payment
  *  available, so `enable` refuses it; this takes nothing else. */
 resend:(context:SetupContext,plan:GuardianFundingPlan)=>Promise<void>;
 /** Start the watchdog again for a plan whose funding went through but whose watchdog didn’t start
  *  (`watchdog_start_failed`). Same revision; Orbit signs and sends nothing, it only starts the watchdog once. */
 startAgain?:(context:SetupContext,plan:GuardianFundingPlan)=>Promise<void>;
 /** Actual source USDC and supported route read, with backend validity deadline. It is not permission to transfer. */
 bridgeEligibility?:(source:SafeScope,destination:SafeScope)=>Promise<{source:SafeScope;destination:SafeScope;canonicalUsdc:boolean;balanceRaw:string;decimals:number;routeAvailable:boolean;expiresAt:string}>;
}
export interface LiveSetupContext {
 status:OnboardingStatus|null;rail:WizardState|null;readiness:BatchPrerequisites|null;
 running:boolean;canRun:boolean;registrationUnknown:boolean;
 /** The rail is at the module step after a stopped run; only Continue setup on the proposer screen uses it, never an automatic run. */
 canContinueModule?:boolean;
 awaitingConfirmation:boolean;runError:string|null;preparationError:string|null;
 /** What to say about runError: Orbit's own sentence when it gave one. */
 runErrorLine?:string;
 /** The last run only couldn't read the network: Orbit's sentence, shown next to a button that says Try again. */
 runWait?:string|null;
 /** A stop card is shown above this screen; its Try again is the one way on. */
 stopped?:boolean;
 /** The typed cause of preparationError, when the report names one the user cannot fix by retrying. */
 preparationCause?:PreparationCause|null;
 /** preparationError came from a connection that failed while preparing: running again is safe and may well work. */
 preparationRetry?:boolean;
 /** The last run stopped because Safe's service did not answer (typed on the report, never on its text). */
 runFault?:ServiceFault|null;
 reviewedGas:GasStatus|null;reviewedAllowlist:AllowlistStatus|null;
 run:()=>Promise<void>;
 /** The same run without recording the user's setup consent; for anything that starts without their click. */
 runAuto?:()=>Promise<void>;
 /** A paid package waiting for an access code's grant, in plain words; a wait, not an error. */
 paidAccessWait?:string|null;
 /** Orbit prepares nothing until the Hyperliquid markets are chosen: the market step opens. */
 askMarkets?:()=>void;
 /** Drafted limits are signed first, here on Approve, because the setup can't be prepared before them. */
 limitsFirst?:boolean;
 /** What the limits form needs, so Approve can ask for the limits again when the waiting ones name other wallets. */
 limitsForm?:{why:string;presets:ServedPresets|{unavailable:string};chainId?:number};
 recheck:()=>void;checkRequestStatus:()=>Promise<void>;backToPackages:()=>void;
 /** Ask Orbit again for the add-network limits carry-over, from the start (the user's Check again). */
 retryCarryOver?:()=>void;
}
export interface SetupReviewReceipts {gas:GasStatus|null;allowlist:AllowlistStatus|null}
export interface WizardIntegration {
 /** Adding a network, the source wallet's name; status reads name it with the chain. */
 sourceSafe?:string;
 /** Same-page explicit reviews only; preserved when the discovered Safe remounts the rail. */
 reviewReceipts?:SetupReviewReceipts;
 scope?:SafeScope;key:string;
 readRail?:(signal:AbortSignal)=>Promise<Envelope>;
 readLastRun?:(signal?:AbortSignal)=>Promise<LastSetupRequest>;
 run?:(revisions:SetupRevisions)=>Promise<SetupReport>;
 recordInputs?:(input:GatherSubmission)=>Promise<void>;
 selectPackages?:(ids:string[])=>Promise<void>;
 /** Adding a network, the source wallet's installed packages; recorded as the selection, no packages screen. */
 copiedPackages?:string[];
 onStatus?:(status:OnboardingStatus|null)=>void;
 /** Which setup utilities (new network connection, Safe API key) the current screen can use. */
 onUtilities?:(need:{rpc:boolean;safeKey:boolean})=>void;
 gather?:(submit:(input:GatherSubmission)=>Promise<void>)=>ReactNode;
 credential?:(live:LiveSetupContext)=>ReactNode;
 /** The network this setup adds to an existing Safe (an add-network journey). */
 addedNetwork?:string;
 /** Adding a network, where the Add click's go-ahead is kept (see AddNetworkPlan); absent on first setup. */
 startConsentKey?:string;
 /** Add Base for the Safe Orbit deployed, so the same address gets its credential there. */
 addChain?:(live:LiveSetupContext)=>void;
 proposer?:(live:LiveSetupContext)=>ReactNode;
 review:(live:LiveSetupContext)=>ReactNode;
 afterExecution:(live:LiveSetupContext)=>ReactNode;
 /** Protection for a network whose setup installs no root (configuration-only): the guardian plan and one Enable. */
 protect?:(live:LiveSetupContext)=>ReactNode;
}
export interface ProductionSetupProps {
 reviewReceipts?:SetupReviewReceipts;
 route:OwnerRoute;context:AddChainContext|null;network:NetworkCapability;
 token:string;presets:import('./presets').ServedPresets|{unavailable:string};
 navigate:import('../console/ownerNavigationHost').Navigate;
 onAddChain:(source:SafeScope,returnTo:'manage_networks'|'onboarding_completion')=>void;
 transport?:ScopedSetupTransport;protection?:SetupProtectionTransport;
 /** Host-owned existing-Safe connection surface, separate from new-Safe input recording. */
 onExisting?:()=>void;
 /** A Safe is already configured on this network, so a chain-only last-run read would be ambiguous. */
 configuredOnNetwork?:boolean;
 /** The copy shown inside Overview's setup card; it never re-routes the page on its own. */
 embedded?:boolean;
}
export function statusMatchesScope(status:OnboardingStatus,scope:SafeScope):boolean {
 const p=status.batch_prerequisites;
 return status.safe===scope.safe&&p?.machine===scope.safe&&p.chain===scope.chain&&p.safe_address.toLowerCase()===scope.address.toLowerCase();
}
export function reviewedMatchesScope(id:ReviewedBatchIdentity,scope:SafeScope):boolean {
 return id.safe===scope.safe&&id.expected_chain_id===scope.chainId&&id.expected_safe.toLowerCase()===scope.address.toLowerCase()&&/^0x[0-9a-f]{64}$/i.test(id.safe_tx_hash);
}
export function exactExecution(result:ReviewedBatchStatus|null,id:ReviewedBatchIdentity,scope:SafeScope):boolean {
 return !!result&&reviewedMatchesScope(id,scope)&&result.safe===scope.safe&&result.safe_address.toLowerCase()===scope.address.toLowerCase()&&result.chain_id===scope.chainId&&result.chain===scope.chain&&result.safe_tx_hash.toLowerCase()===id.safe_tx_hash.toLowerCase()&&result.execution_status==='confirmed'&&!!result.execution&&result.execution_postconditions_met===true&&result.postconditions.root_matches&&result.postconditions.module_enabled&&result.postconditions.operator_active;
}
