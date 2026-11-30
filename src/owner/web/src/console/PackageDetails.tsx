import {chainName} from './ChainIcon';
import {useId,useState} from 'react';
const record=(v:unknown):Record<string,unknown>=>v!==null&&typeof v==='object'&&!Array.isArray(v)?v as Record<string,unknown>:{};
const text=(v:unknown):string|null=>typeof v==='string'&&v.trim()?v:null;
const actionNames:Record<string,string>={account:'Account',account_loan:'Account',account_vault:'Account',account_in_coin0:'Account in coin 0',lend_to_market:'Lend',deposit_vault:'Deposit',withdraw_vault:'Withdraw',withdraw_from_market:'Withdraw',redeem_vault:'Redeem',redeem_vault_relative:'Redeem relative',redeem_from_market_relative:'Redeem relative',emergency_redeem_vault:'Emergency redeem',emergency_redeem_vault_v2:'Emergency redeem v2'};
export const packageActionLabel=(value:string)=>actionNames[value]??value.replace(/_/g,' ').replace(/^./,c=>c.toUpperCase());
const fieldNames:Record<string,string>={fn:'Function signature',args:'Function arguments',expect:'Expected result',who:'Responsible party',check:'Current-state check',set:'Required change',positionId:'Position ID',position_id:'Position ID',instructionKey:'Instruction template',groupId:'Group ID',vars:'Parameters',positionTokens:'Position token addresses',package_id:'Package ID',pubkey:'Public key'};
const fieldName=(key:string)=>fieldNames[key]??key.replace(/_/g,' ').replace(/([a-z])([A-Z])/g,'$1 $2').replace(/^./,c=>c.toUpperCase());
/** One disclosure level: nested values stay visible as labeled groups, never nested toggles. */
export function PackageEvidence({value}:{value:unknown}){
 if(value==null)return <span className="muted">Not supplied</span>;
 if(typeof value==='boolean')return <span>{value?'Yes':'No'}</span>;
 if(typeof value!=='object')return <span>{String(value)}</span>;
 if(Array.isArray(value))return value.length?<ol className="package-evidence-list">{value.map((v,i)=><li key={i}><PackageEvidence value={v}/></li>)}</ol>:<span className="muted">None</span>;
 return <dl className="readable-details package-evidence">{Object.entries(value).map(([key,v])=><div key={key}><dt>{fieldName(key)}</dt><dd><PackageEvidence value={v}/></dd></div>)}</dl>;
}
function PositionRow({position,actions,reason}:{position:unknown;actions:unknown[];reason:string|null}){
 const p=record(position),vars=record(p.vars),[open,setOpen]=useState(false),id=useId(),name=text(vars.label)??'Position';
 const {groupId,...positionEvidence}=p;
 const actionEvidence=actions.map(raw=>{const action=record(raw),{description,...rest}=action;return description===p.positionId?rest:action;});
 return <div className="package-position">
  <strong>{name}</strong>
  <div className="package-action-list" aria-label="Available package actions">{actions.length?actions.map((raw,index)=>{const action=record(raw),label=text(action.label)??text(action.name)??'Action unavailable';return <span className="package-action" key={text(action.name)??index} title={label}>{index>0&&<span aria-hidden="true"> · </span>}{packageActionLabel(label)}</span>;}):<span className="small muted">{reason??'No static actions declared.'}</span>}</div>
  <button className="package-position-expand" aria-label={`${open?'Collapse':'Expand'} ${name}`} aria-expanded={open} aria-controls={id} onClick={()=>setOpen(!open)}>{open?'−':'+'}</button>
  {open&&<div id={id} className="package-position-expanded"><PackageEvidence value={positionEvidence}/><h4>Available actions</h4><ol className="package-evidence-list">{actionEvidence.map((raw,i)=>{const action=record(raw),{label,...details}=action;return <li key={i}><strong>{text(label)?.replace(/_/g,' ').replace(/^./,c=>c.toUpperCase())??text(action.name)??'Action'}</strong><PackageEvidence value={details}/></li>;})}</ol></div>}
 </div>;
}
export function PackageDetails({value,chainId}:{value:unknown;chainId?:number}){
 const response=record(value),manifest=record(response.manifest),metadata=record(manifest.metadata);
 const sections=Object.entries(record(manifest.chains)).sort(([a],[b])=>a===String(chainId)?-1:b===String(chainId)?1:Number(a)-Number(b));
 if(!sections.length)return <div className="package-inspection"><p className="small muted">Position details were not supplied.</p><PackageEvidence value={value}/></div>;
 const template=text(record(metadata.permission_template).kind),templateLabel=template&&({gas_fixed_recipients_v1:'Fixed gas top-ups',erc20_allowlist_v1:'Token transfers to approved recipients',hyperliquid_native_perps_v1:'Hyperliquid perpetual markets'} as Record<string,string>)[template];
 return <div className="package-inspection">
  {text(metadata.description)&&<p>{text(metadata.description)}</p>}
  <p className="small muted">Included in this package. Installation alone does not activate these permissions.</p>
  {sections.map(([chain,raw])=>{
   const section=record(raw),positions=Array.isArray(section.positions)?section.positions:[],declarations=record(record(response.declared_actions)[chain]);
   return <section className="package-chain" key={chain}><h3>{chainName(chain)}{chain===String(chainId)&&<span className="small muted"> · Selected network</span>}</h3>
    {templateLabel&&<p>{templateLabel} · Owner-configured permissions</p>}
    <h4>Included positions <span className="muted">({positions.length})</span></h4>
    {!positions.length&&<p className="small muted">No investment positions in this network's package.</p>}
    {positions.map((position,index)=>{const p=record(position),declared=Array.isArray(declarations.positions)?declarations.positions.map(record).find(row=>row.position_id===p.positionId):undefined,actions=declarations.status==='complete'&&Array.isArray(declared?.actions)?declared.actions:[];return <PositionRow key={text(p.positionId)??index} position={position} actions={actions} reason={declarations.status==='complete'?null:text(declarations.reason)??'Action declarations unavailable.'}/>;})}
   </section>;
  })}
 </div>;
}
