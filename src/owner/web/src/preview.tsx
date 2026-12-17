import {SetupReview, rememberArtifact} from "./wizard/SetupReview";
import type {GuardianFundingPlan,SetupArtifact} from "./wizard/setupIntegration";
import sampleReview from "./console/fixtures/setup-review18.json";
import sampleEffects from "./console/fixtures/setup-review19-effects.json";
// Development-only entry. Never imported by main.tsx or embedded in the binary.
// All API calls stay inside illustrative fixtures; no request reaches an Orbit.
// Review exports deliberately contain no executable transactions.
import { useState } from "react";
import { createRoot } from "react-dom/client";

import { RailView, SetupSitting } from "./wizard/Wizard";
import { AddNetworkPhases } from "./wizard/Stepper";
import { GatherForm } from "./wizard/GatherForm";

import { SetupPanel } from "./console/SetupPanel";
import { InitialNetworkChoice } from "./wizard/InitialNetworkChoice";
import { RecoveryBackup } from "./wizard/RecoveryBackup";
import { SetupCredential } from "./wizard/SetupCredential";
import {GasTopUp, type GasStatus} from './wizard/GasTopUp';
import { GuardianPlanView, SetupCompletion } from "./wizard/SetupFunding";
import { PackageSelection } from "./wizard/PackageSelection";
import { Proposer } from "./wizard/Proposer";
import type { LiveSetupContext } from "./wizard/setupIntegration";
import { Erc20Allowlist, type AllowlistStatus } from "./wizard/Erc20Allowlist";
import type { Stage, WizardState } from "./wizard/types";
import "./styles.css";
import "./quiet.css";
import "./flow-v2.css";

const address = "0x1111111111111111111111111111111111111111";
const safe = "0x2222222222222222222222222222222222222222";
let chain = "base";
const samplePlan=(scope:GuardianFundingPlan['scope'],revision:string,nativeSymbol:string):GuardianFundingPlan=>({scope,revision,available:true,lastEnable:"none",route:"operator_native",sourceAddress:address,guardianAddress:"0x3333333333333333333333333333333333333333",nativeSymbol,amountBaseUnits:"100000000000000",operatorBalanceBaseUnits:"1000000000000000",operatorReserveBaseUnits:"500000000000000",estimatedFeeBaseUnits:"1000000000000",reason:"Sample funding plan"});
const views = ["Network", "Connection", "Backup", "Recovery", "Funding", "Deployment", "Proposer", "Package access", "Packages", "Gas top-up", "Transfers", "Owner review", "Protection", "Protection pending", "Complete", "Failed", "Unreadable", "Add chain · Network", "Add chain · Settings", "Add chain · Protection", "Add chain · Complete"];
const scope={safe:"preview-safe",chain:"base",chainId:8453,address:safe};
const context={chain:"base",chainId:8453,destination:scope};
const sampleIdentity={safe:scope.safe,expected_safe:safe,expected_chain_id:8453,safe_tx_hash:"0x"+"4".repeat(64)};
const sampleArtifact={identity:sampleIdentity,json:JSON.stringify({preview:true,transactions:[]}),body:{...sampleReview.body,reviewed_batch:sampleIdentity,tx_builder_json:{preview:true,transactions:[]},primary_action:{url:`https://app.safe.global/transactions/queue?safe=base:${safe}`},effect_review:sampleEffects}} as unknown as SetupArtifact;
rememberArtifact(sampleArtifact);
const noop=()=>{};
const live={checkRequestStatus:noop,recheck:noop} as unknown as LiveSetupContext;
const networks = [
  {chain:"mainnet",chain_id:1,native_symbol:"ETH",quick_setup:true,initial_setup_available:false},
  {chain:"base",chain_id:8453,native_symbol:"ETH",quick_setup:true,initial_setup_available:true},
  {chain:"hyperevm",chain_id:999,native_symbol:"HYPE",quick_setup:true,initial_setup_available:false},
].map(n=>({...n,requires_setup_plan:n.chain==="hyperevm",environment:"mainnet",existing_safe_config:n.chain!=="optimism",new_setup_available:n.chain!=="optimism",coming_soon:n.chain==="optimism",note:n.quick_setup?"Create a wallet or connect your existing one.":"Existing wallet and enabled module required. New-wallet deployment is unavailable."}));
const steps = [
  ["collect_inputs", "Confirm your setup"], ["operator_ready", "Prepare agent wallet"],
  ["safe_deployed", "Deploy the wallet"], ["module_deployed", "Set up Orbit for your wallet"],
  ["ownership_transferred", "Confirm your approval keys"], ["proposer_set", "Register proposer"],
  ["batch_proposed", "Approve and execute setup"],
];
window.fetch = async (input) => {
  const path = typeof input === "string" ? input : input instanceof URL ? input.pathname : input.url;
  let body: unknown;
  if(path.includes("/api/recovery/status")) body={saved_by_user:false,can_acknowledge:false,retryable:false};
  else if(path.includes("get_reviewed_batch_status")) body={safe:scope.safe,safe_address:safe,chain:"base",chain_id:8453,module:address,safe_tx_hash:sampleIdentity.safe_tx_hash,execution_status:"pending",execution:null,nonce_matches:true,local_root_active:false,next:"Waiting for owner approval."};
  else if(path.includes("get_credential_quote")) body={identity:{safe:scope.safe,expected_safe:safe,expected_chain_id:8453},status:"ready",credential_available:false,free:true};
  else if(path.includes("acquire_credential")) body={identity:{safe:scope.safe,expected_safe:safe,expected_chain_id:8453},status:"complete",credential_available:true,free:true,key_state:"provisional",owner_words:"Your access key is ready. It finishes activating by itself once your Orbit wallet is set up; there's nothing to do."};
  else if (path.includes("get_onboarding_status")) body = {
    safe: "preview-safe", quick_setup: {},
    operator_funding: {chain, chain_id: chain === "base" ? 8453 : 1, address, asset: "ETH", kind: "gas_reserve", balance_wei:"0", reserve_wei:chain === "base" ? "500000000000000" : "5000000000000000", shortfall_wei:chain === "base" ? "500000000000000" : "5000000000000000", send_amount:chain === "base" ? "0.0005" : "0.005", additional_assets:[], package_costs:"not_quoted"},
    batch_prerequisites: {machine:"preview-safe",chain,safe_address:safe,credential_saved:true,packages_ready:true,composition_available:true,can_generate:true,execution_confirmed:false,missing_packages:[]},
  };
  else if (path.includes("list_packages")) {
    if(new URLSearchParams(location.search).get("catalog")==="unavailable") throw new Error("Catalog credential required. No package access is verified.");
    body={packages:["starter-kit","basic-ops-subscribe","gas-top-up","erc20-transfers"].map(id=>({package_id:`dialectic/${id}`,chains:[1,8453,999],access_min_tier:"free"})),unpinned_curators:[]};
  }
  else if (path.includes("create_operator_keystore")) body = {
    address, signer_wired:true,
    backup:{delivered:"NOT in this response, by design"},
  };
  else if (path.includes("generate_onboarding_batch")) body = {
    installs_root:true, calls:["Enable the module on your wallet", "Add your agent as an operator", "Install your approved instruction root"],
    sim:"verified: illustrative preview only; this is not a transaction simulation receipt", next:"Review the calls before owner approval.",
    tx_builder_json:{preview:true,transactions:[],notice:"Illustrative download; cannot execute setup"},
  };
  else if (path.includes("propose_onboarding_batch")) body = {outcome:"preview only",next:"No proposal was sent."};
  else throw new Error("This design preview does not connect to an Orbit or external service.");
  return new Response(JSON.stringify(body), {headers:{"Content-Type":"application/json"}});
};

function Preview() {
  const [gas,setGas]=useState<GasStatus>({chain:'base',draft:{chain:'base',values:{unit:'ETH',operator_amount:'0.0005',guardian_amount:'0.0001'},revision:'sample',skipped:false,confirmed:null},confirmed_for_current_recipients:false,operator_address:address,guardian_address:'0x3333333333333333333333333333333333333333',active:null,package_installed:true,recipient_binding_supported:true});
  const [packages,setPackages]=useState<string[]>([]);
  const [transfers, setTransfers] = useState<AllowlistStatus>({chain:"base",draft:{entries:[{token_address:address,recipient:safe}],revision:"illustrative",skipped:false},confirmed:false,active:{status:"permission_absent"},diff:{added:[],removed:[]}});
  const query = new URLSearchParams(location.search);
  const embedded = query.get("embedded") === "1";
  const [view, setView] = useState(views.includes(query.get("screen") ?? "") ? query.get("screen")! : "Network");
  const [existing, setExisting] = useState(false);
  const [manageHandoff,setManageHandoff]=useState(false);
  const [network, setNetwork] = useState("base");
  const [addNetwork,setAddNetwork]=useState("mainnet");
  const addedScope={safe:"preview-added-safe",chain:addNetwork,chainId:addNetwork==="hyperevm"?999:1,address:safe};
  chain = network;
  const index = view === "Backup" || view === "Funding" ? 1 : view === "Deployment" ? 2 : view === "Proposer" ? 5 : view === "Complete" ? steps.length : 6;
  const stages: Stage[] = steps.map(([id,label], i) => ({id,label,authority: i === 6 ? "needs_owner_signature" : "auto",status:{kind:i<index?"done":i===index?"active":"pending"},receipt:i<index?{source:"verified_on_chain",detail:{preview:"Illustrative progress"}}:undefined}));
  if (view === "Failed") stages[index].status = {kind:"failed",actor:"user",reason:"The RPC rejected the request. Check your endpoint and retry."};
  if (view === "Unreadable") stages[index].status = {kind:"could_not_observe",actor:"curator",why:"The service did not return a status. No transaction outcome is confirmed."};
  if (view === "Backup") stages[1].status = {kind:"could_not_observe",actor:"user",why:"No operator key has been created."};
  if (view === "Funding") stages[1].status = {kind:"waiting",actor:"user",on:"Fund the selected network."};
  if (view === "Owner review") stages[6].status = {kind:"waiting",actor:"user",on:"Review and approve the setup batch."};
  if (view === "Proposer") stages[5].status = {kind:"waiting",actor:"user",on:"You need to add the operator as proposer."};
  const state: WizardState = {first_swap:null,stages,complete:view==="Complete",current_stage_id:steps[index]?.[0]??null,operator:view==="Backup"?null:address,safe:view==="Complete"?safe:null,tier:"free",payment_modes:["operator_pays"]};
  const chooseView = (next: string) => {
    if(next!=="Network"&&next!=="Connection"&&!networks.find(n=>n.chain===network)?.quick_setup)setNetwork("base");
    setView(next);
  };
  const [theme, setTheme] = useState(new URLSearchParams(location.search).get("theme") ?? "dark");
  document.documentElement.dataset.theme = theme;
  const controls = !embedded && <nav className="quiet-preview-tools" aria-label="Preview controls">
    <div>Wizard screen review<small>Current components · Sample data · No transactions</small></div>
    <button disabled={views.indexOf(view)===0} onClick={()=>chooseView(views[views.indexOf(view)-1])}>Previous screen</button>
    <label className="field"><span>Screen</span><select value={view} onChange={e=>chooseView(e.target.value)}>{views.map(v=><option key={v}>{v}</option>)}</select></label>
    <label className="field"><span>Theme</span><select value={theme} onChange={e=>setTheme(e.target.value)}><option value="dark">Dark</option><option value="light">Light</option></select></label>
    <button disabled={views.indexOf(view)===views.length-1} onClick={()=>chooseView(views[views.indexOf(view)+1])}>Next screen</button>
  </nav>;
  return <>
    {controls}
    <div className="wrap quiet-setup setup-v2" id="preview-top">
      <header className="quiet-top"><strong className="orbit-wordmark">ORBIT</strong><span>{view.startsWith("Add chain") ? `Add a chain · ${addNetwork==="hyperevm"?"HyperEVM":"Ethereum"}` : view === "Network" ? "Setup" : network === "mainnet" ? "Ethereum mainnet" : network === "hyperevm" ? "HyperEVM" : network}</span></header>
      {view === "Add chain · Network" ? <InitialNetworkChoice networks={networks.filter(n=>n.chain!=="base")} adding selected={addNetwork} busy={false} onSelect={setAddNetwork} onContinue={()=>setView("Add chain · Settings")}/>
        : view === "Add chain · Settings" ? <GatherForm key={addNetwork} chain={addNetwork} paymentModes={["operator_pays"]} presets={{unavailable:"Sample only"}} inherited={{owners:["0x4444444444444444444444444444444444444444"],threshold:1,provenance:"Using the approval keys from your Base wallet."}} onSubmit={async()=>setView("Add chain · Protection")}/>
        : view === "Add chain · Protection" ? <AddNetworkPhases.Provider value><SetupSitting rail={state} phase="Protect"><GuardianPlanView plan={samplePlan(addedScope,"sample-add",addNetwork==="hyperevm"?"HYPE":"ETH")} busy={false} pending={false} onEnable={()=>setView("Add chain · Complete")} onCheck={noop}/></SetupSitting></AddNetworkPhases.Provider>
        : view === "Add chain · Complete" ? <AddNetworkPhases.Provider value><SetupSitting rail={state} phase="Setup complete"><SetupCompletion scope={addedScope} source={scope} prompt={`Transfer 10 USDC from Base to ${addNetwork==="hyperevm"?"HyperEVM":"Ethereum"}.`} navigate={noop} onAddChain={noop} protectionOn/></SetupSitting></AddNetworkPhases.Provider>
        : view === "Network" ? <InitialNetworkChoice networks={networks} selected={network} busy={false} onSelect={setNetwork} onContinue={()=>setView("Connection")} />
        : view === "Package access" ? <SetupSitting rail={state} phase="Prepare"><SetupCredential context={context} live={live}/></SetupSitting>
        : view === "Gas top-up" ? <SetupSitting rail={state} phase="Packages"><GasTopUp chain="base" status={gas} onChanged={setGas}/></SetupSitting>
        : view === "Packages" ? <SetupSitting rail={state} phase="Packages"><h2 className="wz-h">Choose your packages.</h2><PackageSelection chain={network} required={["dialectic/starter-kit","dialectic/basic-ops-subscribe"]} selected={packages} onSelected={setPackages} onAvailability={noop}/></SetupSitting>
        : view === "Proposer" ? <SetupSitting rail={state} phase="Prepare"><Proposer stage={stages[5]} safe={safe} operator={address} owners={{operatorIsOwner:false,humanOwnerCount:1}}/></SetupSitting>
        : view.startsWith("Protection") ? <SetupSitting rail={state} phase="Protect"><GuardianPlanView plan={samplePlan(scope,"sample","ETH")} busy={false} pending={view==="Protection pending"} onEnable={()=>setView("Protection pending")} onCheck={()=>setView("Complete")}/></SetupSitting>
        : view === "Complete" ? <SetupSitting rail={state} phase="Setup complete"><SetupCompletion scope={scope} prompt={null} navigate={()=>setManageHandoff(true)} onAddChain={noop} protectionOn/></SetupSitting>
        : view === "Connection" && (existing || !networks.find(n=>n.chain===network)?.quick_setup) ? <SetupPanel networks={networks} initialChain={network} onConfigured={()=>{}} />
        : view === "Connection" ? <GatherForm chain={network} requiresSetupPlan={network==="hyperevm"} paymentModes={network==="hyperevm"?[]:["operator_pays"]} presets={{unavailable:"Paid strategy setup happens later."}} onSubmit={async()=>setView("Backup")} onExisting={()=>setExisting(true)} onSaveConnection={async url=>{await new Promise(r=>setTimeout(r,500));if(!url.startsWith("https://"))throw Object.assign(new Error("refused"),{data:{code:"invalid_params",owner_words:"Use an address that starts with https://. Only a node on this computer can use http://."}});}} />
        : view === "Recovery" ? <SetupSitting rail={state} phase="Protect"><RecoveryBackup onSaved={()=>setView("Funding")} /></SetupSitting>
        : view === "Transfers" ? <SetupSitting rail={state} phase="Packages"><Erc20Allowlist chain={network} status={transfers} onChanged={setTransfers} /></SetupSitting>
        : view === "Owner review" ? <SetupSitting rail={state} phase="Approve"><SetupReview context={context} identity={sampleIdentity} live={{...live,readiness:{proposal_transport:"safe_service"}} as unknown as LiveSetupContext} onIdentity={noop} onVerified={noop}/></SetupSitting>
        : <RailView key={`${view}:${network}`} state={state} setupSafe={safe} lastSeen="Illustrative preview" outcome={{outcome:"rail",chain:network,rail:state}} presets={{unavailable:"Preview"}} onAdvance={()=>{if(view==="Backup")setView("Funding");else if(view==="Funding")setView("Deployment");}} />}

      {manageHandoff && view === "Complete" && <p role="status" className="preview-notice">Preview only: Manage would open here. No readiness check was run.</p>}
    </div>
  </>;

}
createRoot(document.getElementById("root")!).render(<Preview />);
