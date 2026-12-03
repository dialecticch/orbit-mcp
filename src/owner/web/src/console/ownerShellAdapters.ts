import type {CheckoutIntent} from './PendingChangesPanel';
import type {ReactNode} from 'react';
import type {OwnerRoute,SafeScope,ReviewReference} from './ownerNavigation';
import type {SubscriptionApprovalRequest} from './subscriptionPayment';
import type {Navigate} from './ownerNavigationHost';
/** Projection of src/onboard/add_chain_context.rs; receipt provenance is not live verification. */
export interface AddChainContext {
 revision:string;
 source:{machine:string;chain:string;chain_id:number;safe:string;owners:string[];threshold:number|null;owner_provenance:string;current_verified:boolean};
 /** `rpc_status`: `configured_unverified` when Orbit already has a connection for this network, `missing` when not. */
 destination:{chain:string;chain_id:number;machine:string|null;safe:string|null;resume_status:string;current_verified:boolean;rpc_status?:string};
 return_to:{page:'manage_networks'|'onboarding_completion';source_machine:string;source_chain_id:number;source_safe:string};
 /** The source wallet's owners and approvals, read on chain; no review step when present and read. */
 copied_owners?:{from_safe:string;from_chain:string;owners:string[];threshold:number;read_from_chain:boolean;provenance:string}|null;
 inheritance_requires_review?:boolean;
 /** The source wallet's installed package ids, copied to the new network. */
 copied_packages?:string[]|null;
}
export interface SetupSlot {
 route:OwnerRoute;context:AddChainContext|null;navigate:Navigate;
 onAddChain:(source:SafeScope,returnTo:'manage_networks'|'onboarding_completion')=>void;
}
/** Integration slots, not mock lifecycle state. Missing adapters render an explicit unavailable state. */
export interface OwnerShellAdapters {
 onApprovalRequired?:(request:SubscriptionApprovalRequest)=>void|Promise<void>;
 setup?:(props:SetupSlot)=>ReactNode;
 watchdog?:(scope:SafeScope,onProposed:(id:string)=>void)=>ReactNode;
 checkout?:(scope:SafeScope)=>ReactNode;
 stageChange?:(scope:SafeScope,intent:CheckoutIntent)=>Promise<void>;
 onchain?:(scope:SafeScope)=>ReactNode;
 review?:(props:{scope:SafeScope;reference:ReviewReference;route:OwnerRoute;navigate:Navigate})=>ReactNode;
}
