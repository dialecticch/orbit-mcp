// Rules: two tabs. Agent rules is the signed mandate, checked by Orbit before every action on all your Safes and
// changed with one signature. On-chain limits are what each Safe's module enforces by itself, one column per
// network, changed with one Safe transaction per network. Editing is in place; the save bar says what signing will
// take. Signing itself stays in the existing review screens.
import {useEffect,useState} from 'react';
import type {LayerAdd,PlanLayout,Proposal} from '../api';
import type {RulesTab,SafeScope,SettingsItem} from './ownerNavigation';
import type {ManagedSafe} from './Console';
import {HomeSection} from './HomeParts';
import {usePlanLayout} from './homeReads';
import {AgentRules} from './AgentRules';
import {OnchainLimits,type StageControl} from './OnchainLimits';
import {Notice,PageHead,Seg} from './ui';
import './ui/pages-rules.css';

export type RulesTabId='agent'|RulesTab;
const TABS=[{id:'agent',label:'Agent rules'},{id:'onchain',label:'On-chain limits'}] as const;
export const RULES_INTRO:Record<RulesTabId,string>={
 agent:'Orbit checks these before every action, on all your wallets. You change them with one signature.',
 onchain:'Your wallet enforces these on each network, even if Orbit is offline. Changing them takes one transaction in your Safe app per network.',
};
/** The agent's own mandate proposal still waiting for you, if any. */
export function agentProposal(proposals:readonly Proposal[]|undefined):Proposal|null {
 return proposals?.find(p=>p.origin==='agent_mcp'&&(p.status??'pending')==='pending')??null;
}

/** Your plan's layout. Upgrade only: the next plan's parts in one approval; a smaller plan isn't available. */
export function PlanSection({layout,busy,line,onMove}:{layout:PlanLayout|null;busy:boolean;line:string|null;onMove:(adds:LayerAdd[])=>void}) {
 if(!layout)return null;
 const names=(adds:LayerAdd[])=>adds.map(a=>a.name).join(', ');
 return <HomeSection id="plan" title="Your plan">
  <p className="op-row-line">{layout.current_words}{layout.style&&<span className="op-row-sub"> · {layout.style}</span>}</p>
  {layout.style_needed&&<p className="op-empty-line">Your agent’s style isn’t recorded yet, so Orbit can’t tell which parts to add. Ask your agent to record it.</p>}
  {layout.layout_move&&<div className="op-row-line" data-plan="layout">
   <span>Your plan has a new layout: {names(layout.layout_move.adds)}. One approval adds it.</span>{' '}
   <button type="button" className="op-button" disabled={busy} onClick={()=>onMove(layout.layout_move!.adds)}>Move to the new layout</button>
  </div>}
  {layout.upgrade&&<div className="op-row-line" data-plan="upgrade">
   <span>{layout.upgrade.words} adds {names(layout.upgrade.adds)}, in one approval.</span>{' '}
   {layout.upgrade.note&&<span className="op-row-sub">{layout.upgrade.note}</span>}{' '}
   <button type="button" className="op-button op-button-primary" disabled={busy} onClick={()=>onMove(layout.upgrade!.adds)}>{busy?'Preparing…':layout.upgrade.words}</button>
  </div>}
  {layout.smaller_plan&&<p className="op-empty-line" data-plan="smaller">{layout.smaller_plan}</p>}
  {line&&<p className="op-empty-line" role="status">{line}</p>}
 </HomeSection>;
}

export interface RulesPageProps {
 tab:RulesTabId;onTab:(tab:RulesTabId)=>void;
 /** The Safe chosen in the top bar; none means all of them. */
 scope?:SafeScope;scopes:readonly SafeScope[];safes:readonly ManagedSafe[];
 /** The Safe whose plan and recipient names the page reads (the chosen one, else Base). */
 home?:SafeScope;
 pendingProposal?:Proposal|null;onOpenProposal:(id:string)=>void;
 /** A new proposal of yours: opens the existing mandate review. */
 onProposed:(id:string)=>void;
 onOpen:(item:SettingsItem,scope:SafeScope)=>void;
 onStaged:(staged:SafeScope[])=>void;stage?:StageControl;
 onMove?:(adds:LayerAdd[])=>Promise<string|null>;
}
export function RulesPage({tab,onTab,scope,scopes,safes,home,pendingProposal,onOpenProposal,onProposed,onOpen,onStaged,stage,onMove}:RulesPageProps) {
 const [editing,setEditing]=useState<RulesTabId|null>(null);
 useEffect(()=>{setEditing(null);},[tab]);
 const layout=usePlanLayout(onMove&&tab==='agent'?home?.safe??null:null);
 const [busy,setBusy]=useState(false),[line,setLine]=useState<string|null>(null);
 const move=(adds:LayerAdd[])=>{if(!onMove)return;setBusy(true);setLine(null);onMove(adds).then(setLine,(e:Error)=>setLine(e.message)).finally(()=>setBusy(false));};
 const networks=scope?[scope]:scopes;
 const modules=Object.fromEntries(safes.map(s=>[s.name,s.module]));
 const isEditing=editing===tab;
 return <div className="v-rules-page" data-page="rules" data-rules-tab={tab}>
  <PageHead title="Rules" sub="What your agent may do, and the limits your wallets enforce on their own."/>
  {pendingProposal&&<Notice action={<button type="button" className="v-btn primary" onClick={()=>onOpenProposal(pendingProposal.id)}>Review and sign</button>}>Your agent proposed new rules. Nothing changes until you sign.</Notice>}
  <div className="v-tabbar">
   <Seg label="Rules" options={TABS} value={tab} onChange={onTab}/>
   {!isEditing&&networks.length>0&&<button type="button" className="v-btn primary" onClick={()=>setEditing(tab)}>{tab==='agent'?'Edit rules':'Edit limits'}</button>}
  </div>
  <p className="v-muted v-intro">{RULES_INTRO[tab]}</p>
  {!networks.length?<p className="v-muted" role="status">Your rules appear once your wallet is set up.</p>
  :tab==='agent'?<AgentRules key="agent" editing={isEditing} onEditDone={()=>setEditing(null)} onProposed={id=>{setEditing(null);onProposed(id);}} basedOn={pendingProposal?.id??null} safe={home?.safe??null} chain={home?.chain??null} onOpenOnchain={()=>onTab('onchain')}>
    {onMove&&!isEditing&&<PlanSection layout={layout.value} busy={busy} line={line} onMove={move}/>}
   </AgentRules>
  :<OnchainLimits key={networks.map(s=>s.safe).join('|')} scopes={networks} modules={modules} editing={isEditing} onEditDone={()=>setEditing(null)} stage={stage} onChange={onOpen} onStaged={staged=>{setEditing(null);onStaged(staged);}}/>}
 </div>;
}
