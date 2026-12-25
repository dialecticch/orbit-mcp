// Onboarding as three steps inside Home, grouping the setup rail's stages into three screens:
//   1. What should your agent do?  (choices and connections)
//   2. Fund it.                    (the agent's wallet, then your Safe)
//   3. Approve once.               (deploy, permissions, protection)
// Data, not an enum: stages before funding are step 1, funding is step 2, everything after is step 3, so a rail with stages
// this list has never seen still lands somewhere honest.
import type {Envelope} from '../wizard/envelope';
import type {Stage} from '../wizard/types';

export type StepState='done'|'current'|'todo'|'attention';
export interface ChecklistStep {n:1|2|3;title:string;sub:string;state:StepState}
export const STEP_TITLES:Record<1|2|3,{title:string;sub:string}>={
 1:{title:'What should your agent do?',sub:'Choose how it works and what it may do.'},
 2:{title:'Fund it',sub:'One transfer for network fees to your agent’s wallet and your dollars to your wallet.'},
 3:{title:'Approve once',sub:'Approve with your approval key; Orbit does the rest.'},
};
/** The funding stages. */
export const FUNDING=new Set(['operator_ready','aha_deposit','safe_funded','deposit']);
/** Stages that are always step 1 even if they come late (choices). */
const CHOICES=new Set(['surface','keystore','rpc_choice','collect_inputs','routing']);

export function stepOf(stages:Stage[],index:number):1|2|3 {
 const id=stages[index].id;
 if(CHOICES.has(id))return 1;
 if(FUNDING.has(id))return 2;
 const firstFunding=stages.findIndex(s=>FUNDING.has(s.id));
 if(firstFunding<0)return index===0?1:3;
 return index<firstFunding?1:3;
}

const finished=(s:Stage)=>s.status.kind==='done'||s.status.kind==='skipped';
const troubled=(s:Stage)=>['failed','contradicted','could_not_observe'].includes(s.status.kind);

/** The three steps for a rail; null when there is no rail to show. */
export function checklist(env:Envelope|null):ChecklistStep[]|null {
 if(!env)return null;
 if(env.outcome==='not_started')return ([1,2,3] as const).map(n=>({n,...STEP_TITLES[n],state:n===1?'current':'todo'}));
 if(env.outcome!=='rail')return null;
 const {stages,current_stage_id,complete}=env.rail;
 const groups:Record<1|2|3,Stage[]>={1:[],2:[],3:[]};
 stages.forEach((_,i)=>groups[stepOf(stages,i)].push(stages[i]));
 const currentStep=current_stage_id?stepOf(stages,stages.findIndex(s=>s.id===current_stage_id)):null;
 return ([1,2,3] as const).map(n=>{
  const g=groups[n];
  const done=complete||(g.length>0&&g.every(finished))||(g.length===0&&currentStep!==null&&n<currentStep);
  // A step after the current one is not the owner's concern yet: its stages
  // can't be observed before the earlier ones run, which isn't trouble.
  const ahead=currentStep!==null&&n>currentStep;
  const state:StepState=done?'done':!ahead&&g.some(troubled)?'attention':currentStep===n?'current':'todo';
  return {n,...STEP_TITLES[n],state};
 });
}

/** The step to continue with: the first not done. */
export function nextStep(steps:ChecklistStep[]):ChecklistStep|null {
 return steps.find(s=>s.state!=='done')??null;
}

/** The funding card the current stage asks
 * for, if it is waiting on a transfer. Gas goes to the agent's wallet; the
 * dollars go to the Safe. Null when nothing is being waited for here, or the
 * rail names no address (never a card without a verified destination). */
export type FundCard={kind:'gas'|'safe';address:string;chain:string};
export function fundCard(env:Envelope|null):FundCard|null {
 if(!env||env.outcome!=='rail'||env.rail.complete)return null;
 const st=env.rail.stages.find(s=>s.id===env.rail.current_stage_id);
 if(!st||!FUNDING.has(st.id)||st.status.kind!=='waiting')return null;
 const address=st.id==='operator_ready'?env.rail.operator:env.rail.safe;
 if(!address||!/^0x[0-9a-fA-F]{40}$/.test(address)||/^0x0{40}$/i.test(address))return null;
 // On other networks Orbit can send the fees itself. Setup asks it to stop before showing this address; Home only leads there.
 if(st.id==='operator_ready'&&env.chain!=='base')return null;
 return {kind:st.id==='operator_ready'?'gas':'safe',address,chain:env.chain};
}

/** The dollars card during "Fund it": the server's predicted Safe
 * address, shown only when the server gave one for this network (it checked
 * the factory, that Orbit can create the Safe now, and, if a Safe is already
 * there, its owners). Never computed here. It names the wallets
 * and how many approve, so the owner checks what they fund. */
export interface DollarsCard {address:string;chain:string;words:string;owners:string[];threshold:number|null}
export function dollarsCard(p:import('../api').PredictedSafe|null|undefined,chain:string|null):DollarsCard|null {
 if(!p||!chain||p.chain!==chain||p.unavailable||p.waiting_for_fees||!p.address||!/^0x[0-9a-fA-F]{40}$/.test(p.address)||/^0x0{40}$/i.test(p.address))return null;
 return {address:p.address,chain,words:p.owned_by??'',owners:(p.owners??[]).filter(o=>/^0x[0-9a-fA-F]{40}$/.test(o)),threshold:typeof p.threshold==='number'?p.threshold:null};
}
/** Until Orbit can create the Safe, the line said instead. */
export function dollarsWaiting(p:import('../api').PredictedSafe|null|undefined,chain:string|null):string|null {
 return p&&chain&&p.chain===chain&&p.waiting_for_fees?(p.note??'Your wallet’s address appears once fees have arrived.'):null;
}
/** "Your approval keys: <full address> and <full address>; 2 of them approve each change." Addresses in full. */
export function walletsLine(c:DollarsCard):string {
 if(!c.owners.length)return '';
 const list=[...c.owners];
 const named=list.length===1?list[0]:`${list.slice(0,-1).join(', ')} and ${list[list.length-1]}`;
 const approve=c.threshold===null?'':list.length===1?'; it approves each change':`; ${c.threshold} of them approve each change`;
 return `Your approval keys: ${named}${approve}.`;
}
/** The approval keys recorded for a wallet that are not the wallet connected on this page, in one plain line:
 * "Not the wallet connected here: <full address>. Continue only if you added this key." Empty when no wallet is
 * connected or every key is the connected wallet. Addresses in full. */
export function otherKeysLine(owners:string[],connected:string|null|undefined):string {
 if(!connected||!/^0x[0-9a-fA-F]{40}$/.test(connected))return '';
 const others=owners.filter(o=>o.toLowerCase()!==connected.toLowerCase());
 if(!others.length)return '';
 const named=others.length===1?others[0]:`${others.slice(0,-1).join(', ')} and ${others[others.length-1]}`;
 return `Not the wallet connected here: ${named}. Continue only if you added ${others.length===1?'this key':'these keys'}.`;
}
