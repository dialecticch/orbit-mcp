// Rules: one page of topics. First the agent rules, which Orbit checks before every action on all your wallets and
// which you change with one signature. Then the limits one network's wallet keeps itself (one transaction per
// wallet). Then your plan. Rows open in place to edit; one bar collects every change and says how many signatures
// apply them. Limits that aren't a number (fee top-ups, token transfers, perp markets, prices and swaps) open their
// existing editor inside the row. Signing itself stays in the existing review screens.
import {useEffect,useState,type ReactNode} from 'react';
import {getRecipients,type LayerAdd,type PlanLayout,type Proposal,type Recipients} from '../api';
import type {RuleRouteKey,SafeScope,SettingsItem} from './ownerNavigation';
import type {ManagedSafe} from './Console';
import {HomeSection} from './HomeParts';
import {usePlanLayout} from './homeReads';
import {PROPOSAL_GONE,RuleEditor,useAgentRules,useTargetNames,type AgentRulesState} from './AgentRules';
import {topUpWords,useOnchainRules,type NetworkReads,type OnchainRulesState,type StageControl} from './OnchainLimits';
import {mandateFieldHelp,visibleFields,type Field} from './MandatePanel';
import {ONCHAIN_GROUPS,RULE_GROUPS,TRANSFER_KEYS,cellKey,inheritsGlobal,onchainValue,otherRuleLabel,parseRecipientCaps,recipientWords,ruleKey,ruleValueParts,rulesSavebarMessage,unplacedFields,type RuleDef} from './rulesModel';
import {chainName} from './ChainIcon';
import {walletLabels} from './OwnerShell';
import {networksHavePerps} from './sidebarModel';
import {addressUrl} from '../wizard/Address';
import {tokenLabel} from '../wizard/Erc20Allowlist';
import {UnitInput} from './UnitInput';
import {WaitSelect} from '../components/WaitChoice';
import type {ControlKey} from './OnchainControlsPanel';
import {Do,FullAddress,Notice,PageHead,Row,Savebar,Seg,Topic} from './ui';
import './ui/pages-rules.css';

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

/** The agent-rule topics in page order. */
const AGENT_TOPICS=['spending','asking','losses','risk','pace','old-prices'] as const;
const changedValue=(f:Field,value:string|undefined)=>(value??'').trim()!==(f.baseline??'').trim();

type Toggle=(id:string)=>void;
function AgentRow({f,def,label,st,open,onToggle}:{f:Field;def?:RuleDef;label:string;st:AgentRulesState;open:boolean;onToggle:Toggle}) {
 const id=`a:${ruleKey(f.field)}`,value=st.values[f.field]??'',changed=changedValue(f,value),err=st.errors[f.field];
 const shown=ruleValueParts(f.field,changed?value:f.baseline);
 return <Row id={id} label={label} sub={err&&!open?err:shown.sub??undefined} value={shown.value} mark={changed||err?'todo':undefined} open={open} onToggle={onToggle}>
  <p>{def?.help??mandateFieldHelp(f)}</p>
  <div className="v-redit"><RuleEditor field={f} def={def} label={label} value={value} disabled={st.busy} onChange={v=>st.setValue(f.field,v)} onInvalid={e=>st.setInvalid(f.field,e)}/>
   {err&&<span className="v-cell-error" role="alert">{err}</span>}</div>
  {(changed||err)&&<Do><button type="button" className="v-btn ghost" disabled={st.busy} onClick={()=>{st.setInvalid(f.field,null);st.setValue(f.field,f.baseline??'');}}>Undo</button></Do>}
 </Row>;
}

/** One number the wallet keeps: price protection in percent, waits as one of Orbit's choices. */
function LimitRow({k,label,wallet,fmt,help,scope,oc,open,onToggle}:{k:ControlKey;label:string;/** The wallet's name. */wallet:string;fmt:'bps'|'dur';help:string;scope:SafeScope;oc:OnchainRulesState;open:boolean;onToggle:Toggle}) {
 const cell=cellKey(k,scope.safe),now=oc.current(k,scope.safe),draft=oc.draft[cell],changed=draft!==undefined&&draft.trim()!==(now??''),err=oc.errors[cell];
 const full=`${label} on ${wallet}`;
 return <Row id={`n:${k}`} label={label} sub={err&&!open?err:undefined} value={onchainValue(fmt,changed?draft:now)} mark={changed||err?'todo':undefined} open={open} onToggle={onToggle}>
  <p>{help}</p>
  {now!==null&&<div className="v-redit">{fmt==='dur'?<WaitSelect wire={draft??now} current={now} label={full} disabled={oc.busy} onChange={next=>oc.onDraft(cell,next)}/>
   :<UnitInput fmt="bps" wire={draft??now} label={full} invalid={!!err} disabled={oc.busy} onChange={next=>oc.onDraft(cell,next)}/>}
   {err&&<span className="v-cell-error" role="alert">{err}</span>}</div>}
  {(changed||err)&&<Do><button type="button" className="v-btn ghost" disabled={oc.busy} onClick={()=>oc.undo(cell)}>Undo</button></Do>}
 </Row>;
}

const LIMIT_HELP:Record<string,string>={
 swap_loss_bps:'A swap that would lose more than this is refused.',
 position_increase_loss_bps:'Adding is refused if it would lose more than this.',
 position_decrease_loss_bps:'Taking out is refused if it would lose more than this.',
 swap_cooldown_seconds:'After any swap, your agent waits this long before the next one, whatever the tokens.',
 instruction_cooldown_seconds:'The same action can’t run again within this time. Adding and reducing count separately.',
 bridge_cooldown_seconds:'After a move, your agent waits this long before the next one by the same bridge.',
};
/** Shown from the start in a network's part; the others wait behind "Show more rules" until changed. */
const MAIN_LIMITS=new Set(['swap_loss_bps']);

/** A wallet read that hasn't answered: one line in the topic, with its own retry. */
function Unread({read,walletName,onRetry}:{read:NetworkReads[keyof NetworkReads];walletName:string;onRetry:()=>void}) {
 if(read.state==='ok')return null;
 return <div className="v-r"><div className="v-rh plain">{read.state==='loading'?<span className="v-rl v-muted" role="status">Reading {walletName}…</span>
  :<span className="v-rl" role="alert">Couldn’t read {walletName} just now</span>}
  {read.state==='error'&&<button type="button" className="v-btn ghost" onClick={onRetry}>Try again</button>}</div></div>;
}

export interface RulesPageProps {
 /** 'onchain': a link led to a wallet's own limits; the page starts there. */
 focus?:'onchain';
 /** A refusal named this limit: its row opens (and starts editing), shown even if it would sit under "Show more". Opening it changes nothing. */
 focusRule?:RuleRouteKey;
 /** The wallet chosen in the top bar; none means all of them. */
 scope?:SafeScope;scopes:readonly SafeScope[];safes:readonly ManagedSafe[];
 /** The wallet whose plan and recipient names the page reads (the chosen one, else Base). */
 home?:SafeScope;
 pendingProposal?:Proposal|null;onOpenProposal:(id:string)=>void;
 /** A new proposal of yours: opens the existing mandate review. */
 onProposed:(id:string)=>void;
 onStaged:(staged:SafeScope[])=>void;stage?:StageControl;
 /** The existing editor for a limit that isn't a number, shown inside its row. */
 panelFor?:(item:SettingsItem,scope:SafeScope)=>ReactNode;
 onMove?:(adds:LayerAdd[])=>Promise<string|null>;
}
/** The row a limit's route opens: agent rules by key; the two transfer caps and Perp markets sit in a wallet's own part. */
export function ruleRouteRow(key:RuleRouteKey):{row:string;part:'all'|'net';perps:boolean} {
 if(key==='perp-markets')return {row:'n:markets',part:'net',perps:true};
 return {row:`a:${key}`,part:(TRANSFER_KEYS as readonly string[]).includes(key)?'net':'all',perps:false};
}
export function RulesPage({focus,focusRule,scope,scopes,safes,home,pendingProposal,onOpenProposal,onProposed,onStaged,stage,panelFor,onMove}:RulesPageProps) {
 const [open,setOpen]=useState<string|null>(null),[editing,setEditing]=useState(false),[more,setMore]=useState({all:false,net:false});
 const [picked,setPicked]=useState<string|null>(null);
 const agent=useAgentRules({editing,basedOn:pendingProposal?.id??null});
 // As the wallet switcher names them: the network, plus the wallet's own name when two share a network.
 const labels=walletLabels(safes,scopes),wallet=(s:SafeScope)=>labels.get(s.safe)??chainName(s.chain),shared=(s:SafeScope)=>wallet(s)!==chainName(s.chain);
 const modules=Object.fromEntries(safes.map(s=>[s.name,s.module]));
 const oc=useOnchainRules({scopes,modules,stage});
 const names=useTargetNames(home?.safe??null);
 const layout=usePlanLayout(onMove?home?.safe??null:null);
 const [planBusy,setPlanBusy]=useState(false),[planLine,setPlanLine]=useState<string|null>(null);
 const move=(adds:LayerAdd[])=>{if(!onMove)return;setPlanBusy(true);setPlanLine(null);onMove(adds).then(setPlanLine,(e:Error)=>setPlanLine(e.message)).finally(()=>setPlanBusy(false));};
 const net=scope??scopes.find(s=>s.safe===picked)??(home&&scopes.find(s=>s.safe===home.safe))??scopes[0];
 // Each recipient's limits as Orbit enforces them; while unread (or on error) the rows keep the mandate's own numbers.
 const [recipientRead,setRecipientRead]=useState<Recipients|null>(null);
 useEffect(()=>{const safe=net?.safe;if(!safe)return;let live=true;getRecipients(safe).then(v=>{if(live&&v.safe===safe)setRecipientRead(v);},()=>{});return()=>{live=false;};},[net?.safe]);
 useEffect(()=>{if(focus==='onchain')document.getElementById('rules-net')?.scrollIntoView?.({block:'start'});},[focus]);
 // A route to one limit: open its row, show its part in full, and on Perp markets pick a wallet that trades perps.
 const target=focusRule?ruleRouteRow(focusRule):null;
 useEffect(()=>{if(!target)return;setOpen(target.row);if(target.row.startsWith('a:'))setEditing(true);setMore(m=>({...m,[target.part]:true}));
  if(target.perps&&!scope){const hl=scopes.find(s=>networksHavePerps([s]));if(hl)setPicked(hl.safe);}},[focusRule]); // eslint-disable-line react-hooks/exhaustive-deps
 const [scrolled,setScrolled]=useState<string|null>(null);
 useEffect(()=>{if(!target||scrolled===target.row||typeof document==='undefined')return;const el=document.querySelector(`[data-row="${target.row}"]`);if(el){el.scrollIntoView?.({block:'center'});setScrolled(target.row);}});
 // Opening an agent rule starts editing: with a proposal from your agent waiting, the rules are then read from it.
 const toggle:Toggle=id=>{setOpen(o=>o===id?null:id);if(id.startsWith('a:'))setEditing(true);};

 const iv=agent.interview,fields=iv?visibleFields(iv.fields,agent.values):[];
 const byKey=new Map(fields.map(f=>[ruleKey(f.field),f]));
 const isChanged=(f:Field)=>changedValue(f,agent.values[f.field])||!!agent.errors[f.field];
 let hiddenAll=0;
 const agentTopic=(gid:typeof AGENT_TOPICS[number])=>{const g=RULE_GROUPS.find(x=>x.id===gid)!;
  const rows=g.rows.flatMap(def=>{const f=byKey.get(def.key);return f?[{f,def}]:[];});
  const shown=rows.filter(r=>more.all||r.def.main||isChanged(r.f));hiddenAll+=rows.length-shown.length;
  return shown.length?<Topic key={gid} id={`rules-${gid}`} level={3} title={g.title} note={g.note}>{shown.map(({f,def})=><AgentRow key={f.field} f={f} def={def} label={def.label} st={agent} open={open===`a:${def.key}`} onToggle={toggle}/>)}</Topic>:null;};
 const otherAll=unplacedFields(fields).filter(f=>editing||!inheritsGlobal(f,agent.values[f.field]));
 const other=otherAll.filter(f=>more.all||isChanged(f));hiddenAll+=otherAll.length-other.length;

 // Sending tokens: every wallet this network may send to, with its tokens and the agent's amounts for it.
 const sent=recipientRead?.safe===net?.safe?recipientRead:null;
 const sentRow=new Map((sent?.recipients??[]).filter(x=>x.source==='transfer_destination').map(x=>[x.address.toLowerCase(),x]));
 const feeRows=(sent?.recipients??[]).filter(x=>x.source==='gas_top_up');
 const erc20=net?oc.reads[net.safe]?.erc20:undefined,perms=erc20?.state==='ok'?erc20.value.active.permissions??[]:[];
 const capField=(k:typeof TRANSFER_KEYS[number])=>byKey.get(k);
 const caps=(k:typeof TRANSFER_KEYS[number])=>{const f=capField(k);return new Map(parseRecipientCaps(f?agent.values[f.field]??f.baseline:null).map(c=>[c.address.toLowerCase(),c.amount]));};
 const perTransfer=caps(TRANSFER_KEYS[0]),perDay=caps(TRANSFER_KEYS[1]);
 const wallets=[...new Map([...perms.map(p=>p.recipient),...perTransfer.keys()].map(a=>[a.toLowerCase(),a])).values()];
 const tokensFor=(a:string)=>perms.filter(p=>p.recipient.toLowerCase()===a.toLowerCase()).map(p=>erc20?.state==='ok'?tokenLabel(erc20.value,p.token_address)??'Token':'Token');
 const money=(v:string|undefined)=>{const n=Number(v);return v&&Number.isFinite(n)?`$${n.toLocaleString('en-US',{maximumFractionDigits:2})}`:null;};

 let hiddenNet=0;
 const limitTopic=(gid:'price'|'waits')=>{if(!net)return null;const g=ONCHAIN_GROUPS.find(x=>x.id===gid)!,read=oc.reads[net.safe]?.module;
  const shown=g.rows.filter(r=>more.net||MAIN_LIMITS.has(r.key)||oc.draft[cellKey(r.key,net.safe)]!==undefined||!!oc.errors[cellKey(r.key,net.safe)]);hiddenNet+=g.rows.length-shown.length;
  if(!shown.length)return null;
  return <Topic id={`rules-${gid}`} level={3} title={g.title} note={g.note}>{read&&read.state!=='ok'?<Unread read={read} walletName={wallet(net)} onRetry={()=>oc.retry(net.safe)}/>
   :shown.map(r=><LimitRow key={r.key} k={r.key} label={r.label} wallet={wallet(net)} fmt={r.fmt} help={LIMIT_HELP[r.key]??''} scope={net} oc={oc} open={open===`n:${r.key}`} onToggle={toggle}/>)}</Topic>;};
 const panelRow=(id:string,label:string,value:ReactNode,help:string,item:SettingsItem)=>net&&<Row key={id} id={id} label={label} value={value} open={open===id} onToggle={toggle}><p>{help}</p>{panelFor&&<div className="v-rpanel">{panelFor(item,net)}</div>}</Row>;
 const netTopics=()=>{if(!net)return null;const r=oc.reads[net.safe];
  const perps=networksHavePerps([net]),markets=r?.perps.state==='ok'?r.perps.value.active?.markets??[]:[];
  const snap=r?.module.state==='ok'?r.module.value:null;
  const routes=(snap?.state.controls?.bridge_recipients??[]).filter(b=>b.allowed===true).map(b=>{const own=scopes.find(s=>String(s.chainId)===b.destination_chain_id&&s.address.toLowerCase()===b.recipient.toLowerCase());return own?shared(own)?wallet(own):`Your ${chainName(own.chain)} wallet`:b.recipient;});
  const feeds=snap?Object.keys(snap.state.feeds??{}).length:null,swappers=snap?Object.keys(snap.state.swappers??{}).length:null;
  const extra=more.net;if(!extra)hiddenNet+=5;
  return <>
   {perps&&<Topic id="rules-perps" level={3} title="Perp markets" note="Markets your agent can trade on Hyperliquid.">
    {r&&r.perps.state!=='ok'?<Unread read={r.perps} walletName={wallet(net)} onRetry={()=>oc.retry(net.safe)}/>:panelRow('n:markets','Markets',markets.length?markets.map(m=>m.label).join(', '):'No markets selected.','Your agent can open positions only in the markets you choose.','perp-markets')}
   </Topic>}
   <Topic id="rules-sending" level={3} title="Sending tokens" note="Who your agent can send to, and how much.">
    {erc20&&erc20.state!=='ok'?<Unread read={erc20} walletName={wallet(net)} onRetry={()=>oc.retry(net.safe)}/>:<>
     {wallets.map(a=>{const id=`w:${a.toLowerCase()}`,name=names[a.toLowerCase()]??a,toks=tokensFor(a),x=money(perTransfer.get(a.toLowerCase())),d=money(perDay.get(a.toLowerCase()));
      const own=sentRow.get(a.toLowerCase()),tokenWords=toks.length?toks.join(', '):null;
      return <Row key={id} id={id} label={name} sub={own&&sent?recipientWords(own,sent.general,tokenWords):[tokenWords??'No tokens',x&&`${x} per transfer${d?`, ${d} per day`:''}`].filter(Boolean).join(' · ')} open={open===id} onToggle={toggle}>
       <FullAddress value={a} name={name} href={addressUrl(net.chain,a)}/>
       <p>Your agent can send only these to this wallet.</p>
      </Row>;})}
     {sent&&feeRows.map(f=>{const id=`w:fee:${f.address.toLowerCase()}`,name=f.role==='guardian'?'Your protection wallet':f.role==='operator'?'Your agent’s wallet':f.address;
      return <Row key={id} id={id} label={name} sub={recipientWords(f,sent.general,null)} open={open===id} onToggle={toggle}><FullAddress value={f.address} name={name} href={addressUrl(net.chain,f.address)}/><p>Orbit sends this fixed amount when this wallet runs low on network fees.</p></Row>;})}
     {wallets.length===0&&<div className="v-r"><div className="v-rh plain"><span className="v-rl v-muted">{sent&&feeRows.length?'Your agent can’t send tokens to any other wallet.':'Your agent can’t send tokens to any wallet.'}</span></div></div>}
     {(extra||TRANSFER_KEYS.some(k=>{const f=capField(k);return !!f&&isChanged(f);}))&&TRANSFER_KEYS.map(k=>{const f=capField(k);return f?<AgentRow key={f.field} f={f} label={k==='caps.per_target'?'Most per transfer, by wallet':'Most per day, by wallet'} st={agent} open={open===`a:${k}`} onToggle={toggle}/>:null;})}
     {panelRow('n:add-wallet','Add a wallet','','Which tokens may be sent to each of your wallets.','token-transfers')}
    </>}
   </Topic>
   {limitTopic('price')}
   {limitTopic('waits')}
   {extra&&<Topic id="rules-fees" level={3} title="Fee top-ups" note="Fixed amounts the agent may send to Orbit’s wallets to pay network fees.">
    {r&&r.gas.state!=='ok'?<Unread read={r.gas} walletName={wallet(net)} onRetry={()=>oc.retry(net.safe)}/>:(['operator','guardian'] as const).map(role=>panelRow(`n:fee-${role}`,role==='operator'?'To the agent’s wallet':'To your protection wallet',r?.gas.state==='ok'?topUpWords(r.gas.value,role):'','Sent each time this wallet is topped up.','gas-top-ups'))}
   </Topic>}
   {extra&&<Topic id="rules-routes" level={3} title="Moving between networks" note="The only places your agent can move funds to on another network.">
    {r&&r.module.state!=='ok'?<Unread read={r.module} walletName={wallet(net)} onRetry={()=>oc.retry(net.safe)}/>:<Row id="n:routes" label="Can move funds to" value={routes.length?routes.join(', '):'None'} open={open==='n:routes'} onToggle={toggle}><p>This can’t be changed in the portal today.</p></Row>}
   </Topic>}
   {extra&&<Topic id="rules-prices" level={3} title="Prices and swaps" note="Where your wallet reads prices and makes swaps.">
    {panelRow('n:feeds','Prices',feeds===null?'':`${feeds} token${feeds===1?'':'s'}`,'Where the price of each token comes from, and how old it may be.','feeds-swappers')}
    {panelRow('n:swappers','Swaps',swappers===null?'':`${swappers} service${swappers===1?'':'s'}`,'The service your wallet may use to swap.','feeds-swappers')}
   </Topic>}
  </>;};

 // One bar for every change: one signature for the agent rules, one transaction per wallet.
 const agentN=agent.changed.length,netN=oc.changes.length,n=agentN+netN;
 const signatures=(agentN?1:0)+new Set(oc.changes.map(c=>c.safe)).size;
 const bad=Object.keys(agent.errors).length+Object.keys(oc.errors).length>0;
 const blocked=bad?'Fix the values marked in red first.':agent.blocked??(netN&&!stage?'Changing on-chain limits isn’t available in this build.':null);
 const busy=agent.busy||oc.busy;
 const discard=()=>{setEditing(false);oc.discard();setOpen(null);};
 const review=async()=>{
  if(busy||blocked)return;
  let staged:SafeScope[]=[];
  if(netN){const done=await oc.submit();if(!done)return;staged=done;}
  if(agentN){const id=await agent.submit();if(!id)return;setEditing(false);setOpen(null);onProposed(id);return;}
  setOpen(null);if(staged.length)onStaged(staged);
 };

 const agentPart=!iv?(agent.failed?<Notice tone="error" action={<button type="button" className="v-btn" onClick={agent.retry}>Try again</button>}>{editing&&pendingProposal&&pendingProposal.id!==agent.gone?'We couldn’t read your agent’s proposal just now. Nothing changed.':'We couldn’t read your rules just now.'}</Notice>:<p className="v-muted" role="status">Reading your rules…</p>)
  :<>{AGENT_TOPICS.map(agentTopic)}
   {other.length>0&&<Topic id="rules-other" level={3} title="Other rules">{other.map(f=><AgentRow key={f.field} f={f} label={otherRuleLabel(f.field)} st={agent} open={open===`a:${ruleKey(f.field)}`} onToggle={toggle}/>)}</Topic>}</>;
 const netPart=netTopics();
 const showMore=(key:'all'|'net',rest:number)=>(rest>0||more[key])&&<div className="v-rules-more"><button type="button" className="v-btn" aria-expanded={more[key]} onClick={()=>setMore(m=>({...m,[key]:!m[key]}))}>{more[key]?'Show fewer rules':`Show ${rest} more rules`}</button></div>;

 return <div className="v-rules-page" data-page="rules">
  <PageHead title="Rules" sub="What your agent may do. Some limits are kept on the wallet itself, others are checked by Orbit."/>
  {pendingProposal&&!editing&&<Notice action={<button type="button" className="v-btn primary" onClick={()=>onOpenProposal(pendingProposal.id)}>Review and sign</button>}>Your agent proposed new rules. Nothing changes until you sign.</Notice>}
  {editing&&agent.gone&&!agent.readFor&&<Notice>{PROPOSAL_GONE}</Notice>}
  {editing&&agent.readFor&&<p className="v-muted v-small" data-based-on={agent.readFor}>Your agent’s proposed rules are filled in and marked as changes. Your changes go on top, and one signature covers both.</p>}
  {!scopes.length?<p className="v-muted" role="status">Your rules appear once your wallet is set up.</p>:<>
   <section className="v-rules-part" aria-labelledby="rules-all"><div className="v-rules-parthead"><h2 id="rules-all">All your wallets</h2><p>Orbit checks these before every action.</p></div>
    {agentPart}{iv&&showMore('all',hiddenAll)}</section>
   {net&&<section className="v-rules-part" id="rules-net" aria-labelledby="rules-net-h"><div className="v-rules-parthead"><h2 id="rules-net-h">{wallet(net)} only</h2><p>{shared(net)?'This':`Your ${chainName(net.chain)}`} wallet keeps these itself, even if Orbit is offline.</p>
     {!scope&&scopes.length>1&&<Seg label={scopes.some(shared)?'Wallet':'Network'} options={scopes.map(s=>({id:s.safe,label:wallet(s)}))} value={net.safe} onChange={id=>{setPicked(id);setOpen(null);}}/>}</div>
    {netPart}{showMore('net',hiddenNet)}</section>}
   {onMove&&layout.value&&<section className="v-rules-part v-rules-plan"><Topic id="rules-plan" title="Your plan"><div className="v-rplan"><PlanSection layout={layout.value} busy={planBusy} line={planLine} onMove={move}/></div></Topic></section>}
  </>}
  {agent.error&&<Notice tone="error">{agent.error}</Notice>}
  {oc.failure&&<Notice tone="error">{oc.failure}</Notice>}
  {(n>0||bad)&&<Savebar message={agent.busy?'Preparing your rules…':oc.busy?'Adding your changes…':blocked??rulesSavebarMessage(n,signatures)}>
   <button type="button" className="v-btn" disabled={busy} onClick={discard}>Discard</button>
   <button type="button" className="v-btn primary" disabled={busy||!!blocked} onClick={()=>void review()}>Review and sign</button>
  </Savebar>}
 </div>;
}
