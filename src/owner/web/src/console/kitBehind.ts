/**
 * What to say when a root mismatch reaches a person.
 *
 * Orbit composes the approval proof from its own copy of the permissions tree. When that copy is behind the Safe the
 * proof cannot be built, and the refusal owes the next action.
 *
 * The discrimination keys on which condition failed, never on what the response carries. A ready plan needs all three
 * of: a composed library whose leaf approves the exact reviewed terms, that library's root equalling the root
 * installed on the module, and the module being enabled on the Safe; any one missing yields the same needs-root
 * status with an empty review. A Safe with no module enabled can still carry a library, so keying on a required root
 * would wrongly tell that person their Orbit's copy is out of date.
 */
export type KitBehindAction='set-up'|'update-kit'|'finish-setup'|'open-packages';
export interface KitBehindFace {
 headline:string;
 sentence:string;
 /** A second line, where the action needs naming separately from the fact. */
 detail?:string;
 primary:{label:string;action:KitBehindAction};
 /** Shown when the repair itself fails, never in place of the primary. */
 copyDetailsOnFailure:boolean;
}
export interface SubscriptionPlanFacts {
 status:string;
 module_enabled?:boolean;
 installed_root?:string|null;
 required_root?:string|null;
 /** Whether a real instruction library is loaded for this Safe at all. */
 library_present?:boolean;
}
const same=(a:string|null|undefined,b:string|null|undefined)=>
 typeof a==='string'&&typeof b==='string'&&a.toLowerCase()===b.toLowerCase();

/** The face for a needs-root plan, or null when the plan is not in that state. */
export function subscriptionRootFace(plan:SubscriptionPlanFacts|null|undefined):KitBehindFace|null {
 if(!plan||plan.status!=='needs_root')return null;
 // 1. The module first. This Safe was never set up for the agent, so updating
 //    Orbit would change nothing, and there is no Update-this-Orbit control.
 if(plan.module_enabled===false)return {
  headline:'This wallet isn’t set up for your agent yet.',
  sentence:'Orbit isn’t turned on for this wallet, so it can’t approve a payment. Set the wallet up first; updating Orbit wouldn’t change it.',
  primary:{label:'Set up this wallet',action:'set-up'},
  copyDetailsOnFailure:false,
 };
 // 2a. A library IS loaded and current, and it simply holds no leaf that can
 //     approve these exact terms. Nothing is behind, so there is nothing for
 //     the repair to bring forward, and offering it would be a remedy that
 //     cannot work — the same defect as telling a bare Safe its Orbit is stale.
 if(typeof plan.required_root!=='string'&&plan.library_present===true)return {
  headline:'This plan can’t be paid yet.',
  sentence:'Orbit’s packages can’t authorise these exact payment terms. Nothing is wrong with your wallet or your plan.',
  detail:'Install or update the Subscription Payment Rail package, then review the payment again.',
  primary:{label:'Open Packages',action:'open-packages'},
  copyDetailsOnFailure:false,
 };
 // 2b. No usable copy at all: Orbit cannot read its own permissions.
 if(typeof plan.required_root!=='string')return {
  headline:'This plan can’t be paid yet.',
  sentence:'Orbit can’t read its copy of your permissions, so it can’t prepare the payment. Your wallet is unaffected.',
  primary:{label:'Refresh from your wallet',action:'update-kit'},
  copyDetailsOnFailure:true,
 };
 // 3. A leaf exists and its root is not the one the module runs: the Safe is
 //    right and only Orbit is behind. Never the other way round.
 if(!same(plan.required_root,plan.installed_root))return {
  headline:'This plan can’t be paid yet.',
  sentence:'Orbit’s copy of your permissions is out of date. Your wallet is already correct; only Orbit is behind.',
  primary:{label:'Refresh from your wallet',action:'update-kit'},
  copyDetailsOnFailure:true,
 };
 // All three conditions look met and the status still says otherwise. Say the
 // honest thing rather than picking the nearest sentence.
 return {
  headline:'This plan can’t be paid yet.',
  sentence:'Orbit can’t prepare the payment from its copy of your permissions. Your wallet is unaffected.',
  primary:{label:'Refresh from your wallet',action:'update-kit'},
  copyDetailsOnFailure:true,
 };
}

/**
 * The adjacent refusal, which arrives as an error rather than a plan status.
 * The operator is not authorized on the module, so nothing about Orbit's
 * copy is wrong and nothing was charged.
 */
export function operatorNotAuthorizedFace(message:string|null|undefined):KitBehindFace|null {
 if(typeof message!=='string'||!/operator is not authorized on this module/i.test(message))return null;
 return {
  headline:'Your agent isn’t authorized on this wallet yet.',
  sentence:'Finish setting the agent up on this wallet before paying; nothing was charged.',
  primary:{label:'Finish setup',action:'finish-setup'},
  copyDetailsOnFailure:false,
 };
}
