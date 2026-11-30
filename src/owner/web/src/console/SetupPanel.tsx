import {Address} from '../wizard/Address';
import {chainName} from './ChainIcon';
/** The names of a comma-separated list of chain keys, for display. */
const networkNames=(chains:string)=>chains.split(',').map(c=>c.trim()).filter(Boolean).map(chainName).join(', ');
import { DetailRows } from "../components/DetailRows";
import { useState } from "react";
import { consoleCall, type NetworkCapability } from "../api";

// An existing Safe into Orbit's config, over `configure_safe`:
// the same probes, module identification, config write and hot-reload the
// agent's tool call runs. Every sentence shown is the tool's own (probe
// verdicts, enumeration lines, the write report). "Check only" runs the tool
// with apply_config=false — nothing is written; "Write config" writes the
// blocks (timestamped backup first) and reloads. The address is typed in
// full, checksum case — the tool refuses anything else, and that refusal is
// shown verbatim.
interface ConfigureSafeResult {
  safe: string;
  probes: { chain: string; probe: string; kind: string }[];
  chains: {
    chain: string;
    name: string;
    rpc_source: string;
    module: string | null;
    module_source: string;
    deploy_block: number | null;
    identification: string[];
  }[];
  config:
    | { path: string; created: boolean; backup?: string; machines: string[] }
    | { applied: false; would_write: string[]; replaces_placeholder: string | null };
  refresh: unknown;
  next: string;
}

export function SetupPanel({ onConfigured, networks = [], initialSafe = "", initialChain = "" }: { onConfigured: () => void; networks?: NetworkCapability[]; initialSafe?: string; initialChain?: string }) {
  const [question,setQuestion]=useState("safe");
  const [safe, setSafe] = useState(initialSafe);
  const [chains, setChains] = useState(initialChain);
  const [rpc, setRpc] = useState("");
  const [module, setModule] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ConfigureSafeResult | null>(null);

  const chainList = chains
    .split(/[,\s]+/)
    .map((c) => c.trim())
    .filter(Boolean);

  const run = async (apply: boolean) => {
    setBusy(true);
    setError(null);
    setResult(null);
    const input: Record<string, unknown> = { safe: safe.trim(), apply_config: apply };
    if (chainList.length > 0) {
      input.chains = chainList.map((chain, i) => {
        const c: Record<string, string> = { chain };
        // One RPC / one module: they apply to a SINGLE named chain (naming
        // several with one module would be a guess about which one).
        if (chainList.length === 1 && i === 0) {
          if (rpc.trim()) c.rpc = rpc.trim();
          if (module.trim()) c.module = module.trim();
        }
        return c;
      });
    }
    try {
      const r = await consoleCall<ConfigureSafeResult>("configure_safe", input);
      setResult(r);
      if (apply) onConfigured();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

    const order=["safe","network","rpc","module","review"];
    const title:Record<string,string>={safe:"Connect your wallet.",network:"Choose its network.",rpc:"Connect to the network.",module:"Find your module.",review:"Review this connection."};
    const advance=()=>{
      setError(null);
      if(question==="safe"&&!/^0x[0-9a-fA-F]{40}$/.test(safe.trim())){setError("Enter the full wallet address.");return;}
      if(question==="network"&&chainList.length!==1){setError("Choose one network.");return;}
      if(question==="rpc"&&rpc.trim()&&!/^https?:\/\/\S+$/.test(rpc.trim())){setError("Enter a connection address starting with http(s), or leave it empty to use the configured connection.");return;}
      if(question==="module"&&module.trim()&&!/^0x[0-9a-fA-F]{40}$/.test(module.trim())){setError("Enter a full module address, or leave it empty for discovery.");return;}
      setQuestion(order[order.indexOf(question)+1]);
    };
    return <section className="wz-stop" data-console-panel="setup">
      <h2 className="wz-h">{title[question]}</h2>
      <p className="wz-lede">{question==="safe"?"Use an existing wallet with a Makina module.":question==="module"?"Leave blank to discover the enabled module.":question==="rpc"?"Leave blank to use the configured endpoint.":"Verify the connection before saving."}</p>
      {question==="safe"&&<label className="field"><span>Full wallet address</span><input className="wz-input" value={safe} onChange={e=>setSafe(e.target.value)} placeholder="0x…"/></label>}
      {question==="network"&&<label className="field"><span>Network</span>{networks.length?<select value={chains} onChange={e=>{setChains(e.target.value);setRpc("");setModule("");}}><option value="">Choose network</option>{networks.filter(n=>!n.setup_retired).map(n=><option key={n.chain} value={n.chain} disabled={n.coming_soon || n.new_setup_available === false}>{chainName(n.chain)}{n.coming_soon ? " · Coming soon" : ""}</option>)}</select>:<input className="wz-input" value={chains} onChange={e=>setChains(e.target.value)}/>}</label>}
      {question==="rpc"&&<label className="field"><span>{networkNames(chains)} connection address (optional)</span><input className="wz-input" value={rpc} onChange={e=>setRpc(e.target.value)} placeholder="https://…"/></label>}
      {question==="module"&&<label className="field"><span>Module address (optional)</span><input className="wz-input" value={module} onChange={e=>setModule(e.target.value)} placeholder="0x…"/></label>}
      {question==="review"&&<><DetailRows rows={[{label:"Wallet",value:<Address value={safe} label="Wallet"/>},{label:"Network",value:networkNames(chains)},{label:"Network connection",value:rpc?"Custom connection":"Configured connection"},{label:"Module",value:module||"Discover on chain"}]}/></>}
      {error&&<p role="alert" className="wz-problem">{error}</p>}
      <div className="wz-actions"><button className="wz-primary" disabled={busy} onClick={()=>question==="review"?void run(!!result):advance()}>{busy?"Checking…":question==="review"?result?"Connect this wallet":"Check connection":"Continue"}</button></div>
      {question!=="safe"&&<button className="wz-ghost" disabled={busy} onClick={()=>{setResult(null);setError(null);setQuestion(order[order.indexOf(question)-1]);}}>Back</button>}
      <p className="wz-milestone">Choose · 1 of 5</p>
    </section>;
}

