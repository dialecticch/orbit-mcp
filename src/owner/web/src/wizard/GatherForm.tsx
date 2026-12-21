import { PhaseSteps } from "./Stepper";
import {AddressInline} from './Address';
// Quiet question sequence; the existing gather validator and record payload remain authoritative.
import { Component, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { WagmiContext, useAccount } from "wagmi";
import { useConnectModal } from "@rainbow-me/rainbowkit";
import { MaskedUrlInput } from "./MaskedUrlInput";
import type { GatherAnswers } from "./Gather";
import { d6IsAStop, gatherProblems, ownerAddressProblem } from "./Gather";
import type { ServedPresets } from "./presets";
import type { PaymentMode } from "./types";
import { DetailRows } from "../components/DetailRows";
import { ExplicitSetupPlan } from "./ExplicitSetupPlan";
import { setupPackageName } from "./PackageSelection";
import { Trouble } from "./Trouble";
import { OwnersMismatch } from "./ownersMismatch";
import { OwnConnection } from "./OwnConnection";

/** Orbit's own sentence for the owner when a save is refused (`data.owner_words`, the refusal's typed words), or null.
 * Only that field is shown: any other error text (a page check, a technical reason) keeps the screen's fixed sentence. */
export function orbitWords(e:unknown):string|null{
  const words=(e as {data?:{owner_words?:unknown}}|null)?.data?.owner_words;
  return typeof words==='string'&&words.trim()?words.trim():null;
}

export interface GatherSubmission {
  signers: string[]; threshold: number; tier: GatherAnswers["tier"]; preset: string;
  /** The user saw Orbit's warning that these differ from the source wallet's and continued anyway. */
  ownersConfirmed?: boolean;
  balanceAnchor: string; hasSafe: boolean; safeAddress: string;
  rpcProfile: GatherAnswers["rpcProfile"]; rpcUrl: string; packageIds?: string[];
  proposalTransport?: "safe_service" | "owner_export";
}
export function GatherForm({paymentModes, chain, onSubmit, onExisting, requiresSetupPlan=false,inherited,preselect,onSaveConnection,connectionSaved=false}: {
  /** Adding a network Orbit already has a connection for: no connection screen. The public choice recorded never replaces it. */
  connectionSaved?: boolean;
  /** First setup: saves the owner's own connection with Orbit (it checks it at once). Absent, the choice is not offered. */
  onSaveConnection?: (url: string) => Promise<void>;
  /** Adding a network: the source wallet's packages; the packages step starts from those this network offers. */ preselect?: readonly string[];
  paymentModes: PaymentMode[]; chain?: string | null; presets: ServedPresets | {unavailable:string};
  onSubmit?: (s: GatherSubmission) => Promise<void>; onExisting?: () => void;
  requiresSetupPlan?: boolean;
  inherited?:{owners:string[];threshold:number;provenance:string;
    /** Read from the source wallet on chain; recorded without a review step. */ copied?:boolean};
}) {
  const networkLabel=chain==='mainnet'?'Ethereum mainnet':chain==='base'?'Base mainnet':chain==='hyperevm'?'HyperEVM':chain??'the selected network';
  // Merged flow: owners (rows + approvals on one screen) → connection (endpoint inline) → payment → packages → confirm.
  // The Safe question (new / existing) is asked on the Start screen; the form opens on owners unless a caller still routes here.
  // A first setup opens on Connect wallet and records Orbit's public connection, with no wallet-type, connection or confirm
  // screens. Add-network (inherited owners) and setup-plan networks keep theirs.
  const firstSetup=!inherited&&!requiresSetupPlan;
  const [step,setStep]=useState(firstSetup?'connect':inherited||!onExisting?'owners':'route');
  const [hasSafe,setHasSafe]=useState(false);
  // Adding a network Orbit already connects to: no connection screen; the public choice recorded keeps the owner's own connection.
  const connectionKnown=!!inherited&&connectionSaved;
  const [rpcProfile,setRpcProfile]=useState<GatherAnswers['rpcProfile']>(firstSetup||connectionKnown?'public':'private');
  const [rpcUrl,setRpcUrl]=useState('');
  // The first setup's own connection, once Orbit has accepted it; null keeps Orbit's public one.
  const [ownUrl,setOwnUrl]=useState<string|null>(null);
  const [signers,setSigners]=useState(inherited?.owners??['']);
  // Approvals default to every owner until the user picks otherwise.
  const [thresholdChoice,setThresholdChoice]=useState<number|null>(inherited?inherited.threshold:null);
  const [payMode,setPayMode]=useState<PaymentMode|null>(paymentModes.length===1?paymentModes[0]:null);
  const [errors,setErrors]=useState<string[]>([]);
  const [busy,setBusy]=useState(false);
  const [failed,setFailed]=useState<string|null>(null);
  const [packages,setPackages]=useState<string[]>([]);
  const [planReady,setPlanReady]=useState(false);
  const filled=signers.filter(s=>s.trim()!=='');
  const threshold=thresholdChoice===null?Math.max(1,filled.length):Math.min(Math.max(1,thresholdChoice),Math.max(1,filled.length));
  const reviewStep=requiresSetupPlan?'packages':'review';
  const answers: GatherAnswers={hasSafe,safeAddress:'',rpcProfile,rpcUrl,signers,threshold,tier:'free',balanceAnchor:'',preset:''};
  const go=(next:string)=>{setErrors([]);setFailed(null);setStep(next);};
  const ownerProblems=(index:number)=> {
    const value=signers[index].trim();
    const problem=ownerAddressProblem(value);
    if(problem)return [problem];
    if(signers.some((s,i)=>i!==index&&s.trim().toLowerCase()===value.toLowerCase()))return ['Each wallet address must be different.'];
    return [];
  };
  const lastSigners=useRef<string[]>([]);
  const record=async(owners:string[],ownersConfirmed=false)=>{
    if(!onSubmit)return false;
    lastSigners.current=owners;setFailed(null);setBusy(true);
    try{await onSubmit({...answers,signers:owners,threshold:owners.length>1?threshold:1,rpcProfile:ownUrl?'private':'public',rpcUrl:ownUrl??'',...(ownersConfirmed?{ownersConfirmed:true}:{})});return true;}
    catch(e){
      // Orbit's fresh read of the source wallet differs; show its current owners to check.
      if(e instanceof OwnersMismatch){if(e.signers.length){setSigners(e.signers);if(e.threshold!==null)setThresholdChoice(e.threshold);}setMismatch(true);setBusy(false);setStep('owners');return false;}
      setFailed(orbitWords(e)??'');setBusy(false);return false;}
  };
  const [mismatch,setMismatch]=useState(false);
  // Owners copied from the source wallet on chain are recorded at once, with Orbit's public connection. If that
  // fails, the owners screen shows them so the user can continue or change them.
  const [copying,setCopying]=useState(!!inherited?.copied&&!!onSubmit&&!requiresSetupPlan&&!d6IsAStop(paymentModes));
  const copyStarted=useRef(false);
  useEffect(()=>{if(!copying||copyStarted.current||!inherited)return;copyStarted.current=true;
    void record(inherited.owners).then(ok=>{if(!ok)setCopying(false);});},[copying]); // eslint-disable-line react-hooks/exhaustive-deps
  const connected=(address:string)=>{setSigners([address]);if(d6IsAStop(paymentModes))go('payment');else void record([address]);};
  const next=async()=>{
    setFailed(null);
    if(step==='route'){if(hasSafe)onExisting?.();else go('owners');return;}
    if(step==='owners'){
      const problems=signers.flatMap((_,index)=>ownerProblems(index).map(p=>signers.length>1?`Wallet ${index+1}: ${p}`:p));
      const rest=gatherProblems(answers).filter(p=>p.includes('signatures'));
      if(problems.length||rest.length){setErrors([...problems,...rest]);return;}
      if(firstSetup){const owners=signers.map(s=>s.trim()).filter(Boolean);if(d6IsAStop(paymentModes))go('payment');else void record(owners);return;}
      // After Orbit's warning, Continue records these wallets as they are; never overwritten again.
      if(mismatch){void record(signers.map(s=>s.trim()).filter(Boolean),true);return;}
      // Adding a network records here; no connection or confirm screens (a saved connection is kept, otherwise Orbit's public one).
      if(inherited&&!requiresSetupPlan&&!d6IsAStop(paymentModes)){void record(signers.map(s=>s.trim()).filter(Boolean));return;}
      go(connectionKnown?d6IsAStop(paymentModes)?'payment':reviewStep:'connection');return;
    }
    if(step==='connection'){const problems=gatherProblems(answers).filter(p=>p.includes('connection'));if(problems.length)setErrors(problems);else go(d6IsAStop(paymentModes)?'payment':reviewStep);return;}
    if(step==='payment'){if(!payMode)setErrors(['Choose who pays for the data credential.']);else if(firstSetup)void record(signers.map(s=>s.trim()).filter(Boolean));else go(reviewStep);return;}
    if(step==='packages'){if(!planReady)return;go('review');return;}
    const problems=gatherProblems(answers);if(problems.length){setErrors(problems);return;}
    if(!onSubmit)return;
    setBusy(true);
    try {await onSubmit({...answers,signers:signers.map(s=>s.trim()).filter(Boolean),rpcUrl:rpcUrl.trim(),...(requiresSetupPlan?{packageIds:packages,proposalTransport:'owner_export' as const}:{})});}
    catch(e){setFailed(orbitWords(e)??'');setBusy(false);}
  };
  const back=()=>{
    if(step==='owners'){if(firstSetup)go('connect');else if(onExisting&&!inherited)go('route');}
    else if(step==='connection')go('owners');
    else if(step==='payment')go(firstSetup||connectionKnown?'owners':'connection');
    else if(step==='packages')go(d6IsAStop(paymentModes)?'payment':connectionKnown?'owners':'connection');
    else go(requiresSetupPlan?'packages':d6IsAStop(paymentModes)?'payment':connectionKnown?'owners':'connection');
  };
  const titles:Record<string,string>={route:'Your Orbit wallet.',owners:'Which address will own your Orbit wallet?',connection:'Connect to your network.',payment:'Who pays for data access?',packages:'Choose your packages.',review:'Confirm your setup.'};
  const ledes:Record<string,string>={route:'',owners:`Paste the address of a wallet you already use, like MetaMask, Rabby or a Ledger. This address will own your Orbit wallet and approve any changes to it.`,connection:`Paste the HTTPS RPC endpoint you use for ${networkLabel}, or use a public one to test.`,payment:'Choose which wallet pays the one-time credential.',packages:'These are included and free.',review:'Check everything once; you can change it before continuing.'};
  const n=Math.max(1,filled.length);
  const ownConnection=firstSetup&&onSaveConnection?<div className="wz-own-connection"><OwnConnection network={networkLabel.replace(/ mainnet$/,'')} saved={!!ownUrl} onSave={onSaveConnection} onSaved={setOwnUrl}/></div>:null;
  if(copying)return <section className="wz-stop wz-working" data-stop="gather" data-question="copied">
    <PhaseSteps phase="Start"/>
    <h2 className="wz-h">Setting up {networkLabel.replace(/ mainnet$/,'')}.</h2>
    <p className="wz-lede" role="status">Using the same owner wallets and approvals as your other Orbit wallet.</p>
  </section>;
  if(step==='connect')return <section className="wz-stop" data-stop="gather" data-question="connect">
    <PhaseSteps phase="Start"/>
    <h2 className="wz-h">Set up your Orbit wallet.</h2>
    <p className="wz-lede">Orbit creates a <a href="https://safe.global/" target="_blank" rel="noreferrer">Safe wallet</a> on {networkLabel.replace(/ mainnet$/,'')} that only you own. Connect the wallet that will own it, like MetaMask, Rabby or a Ledger.</p>
    <p className="wz-small wz-muted">You can add Ethereum and HyperEVM once you’re set up.</p>
    <ConnectBoundary fallback={<div className="wz-actions"><button className="wz-primary" disabled>Connect wallet</button></div>}>
      <ConnectOwnerWhenAvailable busy={busy} onConnected={connected}/>
    </ConnectBoundary>
    {failed!==null&&<Trouble sentence={failed||"Your wallet couldn’t be saved. Check your connection, then try again."} primary={{label:'Try again',onClick:()=>void record(lastSigners.current),disabled:busy}}/>}
    <div className="wz-connect-alternatives">
      <button type="button" className="wz-text-link" disabled={busy} onClick={()=>go('owners')}>Paste an address instead</button>
      {onExisting&&<button type="button" className="wz-text-link" disabled={busy} onClick={onExisting}>I already have a Safe wallet</button>}
    </div>
    {ownConnection}
  </section>;
  return <section className="wz-stop" data-stop="gather" data-question={step}>
    {/* The step bar from the first question on, so the whole journey is visible. */}
    <PhaseSteps phase="Start"/>
    <h2 className="wz-h">{titles[step]}</h2>{inherited&&step==='owners'&&<p className="wz-small">{inherited.provenance}</p>}
    {step==='route'
      ? <p className="wz-lede">Deploy or use an existing <a href="https://safe.global/" target="_blank" rel="noreferrer">Safe Wallet</a> that you control at all times. You will be able to select what actions Orbit can do on your behalf.</p>
      : <p className="wz-lede">{ledes[step]}</p>}
    {step==='route'&&<fieldset className="wz-field"><legend className="sr-only">Wallet choice</legend>
      <label className="wz-choice"><input type="radio" name="safe-route" checked={!hasSafe} onChange={()=>setHasSafe(false)}/>Create a new wallet</label>
      <label className="wz-choice"><input type="radio" name="safe-route" checked={hasSafe} onChange={()=>setHasSafe(true)}/>Connect an existing wallet</label>
      {hasSafe&&!onExisting&&<p role="status">Existing-wallet configuration is unavailable in this view.</p>}
    </fieldset>}
    {step==='owners'&&<>
      {signers.map((s,i)=><div className="field wz-owner-row" key={i}><label className="field"><span>{signers.length>1?`Wallet ${i+1}`:'Your wallet address'}</span><input className="wz-input wz-mono" autoFocus={i===0&&s===''} value={s} spellCheck={false} placeholder="0x…" onChange={e=>setSigners(old=>old.map((v,j)=>j===i?e.target.value:v))} aria-invalid={errors.some(err=>err.startsWith(`Wallet ${i+1}:`)||(signers.length===1&&errors.length>0))}/></label>{signers.length>1&&<button type="button" className="wz-ghost" onClick={()=>{setSigners(old=>old.filter((_,j)=>j!==i));setErrors([]);}}>Remove</button>}</div>)}
      {/* A second wallet is optional; the approvals count only matters once there is one. */}
      <p className="wz-small"><button type="button" className="wz-text-link" data-action="add-owner" onClick={()=>setSigners(old=>[...old,''])}>Add a second wallet</button></p>
      {n>1&&<label className="field"><span>Approvals needed</span><select className="wz-input" value={threshold} onChange={e=>setThresholdChoice(Number(e.target.value))} aria-label="Approvals needed">{Array.from({length:n},(_,k)=>k+1).map(k=><option key={k} value={k}>{approvalsLabel(k,n)}</option>)}</select></label>}
    </>}
    {step==='connection'&&<fieldset className="wz-field"><legend className="sr-only">Connection type</legend>
      <label className="wz-choice"><input type="radio" name="rpc-profile" checked={rpcProfile==='private'} onChange={()=>setRpcProfile('private')}/><span>Private endpoint<small>Recommended for reliable checks</small></span></label>
      <label className="wz-choice"><input type="radio" name="rpc-profile" checked={rpcProfile==='public'} onChange={()=>setRpcProfile('public')}/><span>Public endpoint<small>No API key required; may be rate-limited</small></span></label>
    </fieldset>}
    {step==='connection'&&rpcProfile==='private'&&<label className="field wz-rpc-field"><span>Your {networkLabel} RPC endpoint</span><MaskedUrlInput className="wz-input" toggleClassName="wz-text-link wz-reveal" value={rpcUrl} placeholder="https://…" onChange={e=>setRpcUrl(e.target.value)} aria-invalid={errors.length>0}/></label>}
    {step==='connection'&&rpcProfile==='private'&&<details className="wz-details"><summary>Where do I get an RPC endpoint?</summary>
      <ol className="detail-list">
        <li>Open the <a href="https://dashboard.alchemy.com/" target="_blank" rel="noreferrer">Alchemy dashboard</a> and create an app.</li>
        <li>Select <strong>{networkLabel}</strong>, not a testnet.</li>
        <li>Copy the app’s HTTPS address and paste it above.</li>
      </ol>
      <p className="wz-small">Already use another provider? Its {networkLabel} HTTP(S) endpoint works here too.</p>
      <p className="wz-small"><a href="https://www.alchemy.com/docs/chains" target="_blank" rel="noreferrer">Provider setup guide</a></p>
    </details>}
    {step==='payment'&&<fieldset className="wz-field"><legend className="sr-only">Credential payer</legend>{paymentModes.map(m=><label className="wz-choice" key={m}><input type="radio" name="payment" checked={payMode===m} onChange={()=>setPayMode(m)}/>{m==='user_pays'?'My wallet':'Agent wallet'}</label>)}</fieldset>}
    {step==='packages'&&chain&&<ExplicitSetupPlan chain={chain} selected={packages} onSelected={setPackages} onReady={setPlanReady} preselect={preselect} />}
    {step==='review'&&requiresSetupPlan&&<DetailRows rows={[{label:'Packages',value:packages.map(id=>setupPackageName(id)).join(', ')},{label:'Approval',value:'In your Safe app, with a file Orbit prepares'}]}/>}
    {step==='review'&&<div className="wz-gather-review"><DetailRows rows={[{label:'Network',value:networkLabel},{label:'Wallet',value:'Create new'},...(connectionKnown?[]:[{label:'Connection',value:rpcProfile==='private'?'Private endpoint':'Public endpoint'}]),{label:filled.length>1?'Your wallets':'Your wallet',value:filled.map(s=><div key={s}><AddressInline value={s} chain={chain}/></div>)},...(filled.length>1?[{label:'Approvals needed',value:`${threshold} of ${filled.length}`}]:[])]}/>
      </div>}
    {step==='owners'&&ownConnection}
    {mismatch&&step==='owners'&&<p className="wz-small" role="status">These wallets don’t match the ones that control your other Orbit wallet right now. Orbit filled in the ones it just read; check them, then continue.</p>}
    {errors.length>0&&<ul className="wz-list wz-problem" role="alert">{errors.map(e=><li key={e}>{e}</li>)}</ul>}
    {failed!==null&&<Trouble sentence={failed||"These settings could not be saved. Check the network and connection, then try again."}/>}
    <div className="wz-actions"><button className="wz-primary" disabled={busy||(step==='packages'&&!planReady)||(step==='review'&&(!onSubmit||(requiresSetupPlan&&!planReady)))||(step==='route'&&hasSafe&&!onExisting)} onClick={()=>void next()}>{busy?'Recording…':step==='route'&&hasSafe?'Connect existing wallet':step==='review'?'Continue to agent wallet':'Continue'}</button></div>
    {step==='review'&&!onSubmit&&<p role="status">Setup recording is unavailable in this view.</p>}
    {step!=='route'&&(firstSetup&&step==='owners'||!(step==='owners'&&(inherited||!onExisting)))&&<p className="wz-small"><button className="wz-text-link" disabled={busy} onClick={back}>Back</button></p>}
  </section>;
}
export function showProblems(touched:boolean,problems:string[]):boolean{return touched&&problems.length>0;}

/** Approvals are counted across the wallets you control. */
export function approvalsLabel(k:number,n:number):string {
  return n===1?`${k}`:`${k} of ${n}`;
}

/** Connect wallet: the connected wallet is always shown and recorded only on Continue. Switching accounts in the wallet
 *  updates the address shown here before anything is recorded. */
function ConnectOwner({busy,onConnected}:{busy:boolean;onConnected:(address:string)=>void}){
  const {address,isConnected}=useAccount();
  const {openConnectModal}=useConnectModal();
  if(isConnected&&address)return <div className="wz-connected" data-connected-owner="">
    <p className="wz-small wz-muted">This wallet will own your Orbit wallet:</p>
    <AddressInline value={address}/>
    <p className="wz-small wz-muted">Wrong account? Switch it in your wallet; this updates.</p>
    <div className="wz-actions"><button className="wz-primary" disabled={busy} onClick={()=>onConnected(address)}>{busy?'Recording…':'Continue with this wallet'}</button></div>
  </div>;
  return <div className="wz-actions">
    <button className="wz-primary" disabled={busy||!openConnectModal} onClick={()=>openConnectModal?.()}>{busy?'Recording…':'Connect wallet'}</button>
  </div>;
}

/** Without the wallet providers (a failed connector load, or a page rendered without them) Connect is unavailable and
 *  the owner pastes an address instead. */
function ConnectOwnerWhenAvailable(props:{busy:boolean;onConnected:(address:string)=>void}){
  return useContext(WagmiContext)?<ConnectOwner {...props}/>:<div className="wz-actions"><button className="wz-primary" disabled>Connect wallet</button></div>;
}

/** The wallet connector can fail to load; the owner can still paste an address. */
class ConnectBoundary extends Component<{fallback:ReactNode;children:ReactNode},{failed:boolean}>{
  state={failed:false};
  static getDerivedStateFromError(){return {failed:true};}
  componentDidCatch(){/* the paste link below still works */}
  render(){return this.state.failed?this.props.fallback:this.props.children;}
}
