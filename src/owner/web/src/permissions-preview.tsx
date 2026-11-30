// Development-only visual fixtures. No request reaches an Orbit or a chain.
import { PermissionsPanel } from "./console/PermissionsPanel";
import { type GasValues } from "./wizard/GasTopUp";
import { parseUnits } from "viem";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Erc20PermissionsPanel } from "./console/Erc20PermissionsPanel";
import { PerpPermissionsPanel, type PerpStatus } from "./console/PerpPermissionsPanel";
import "./styles.css";
import "./quiet.css";
const token = "0x1111111111111111111111111111111111111111";
let transfers = [{ token_address: token, recipient: "0x2222222222222222222222222222222222222222" }];
let draft = { entries: transfers, revision: "preview-1", skipped: false };
let confirmed = false;
let activeMarkets = ["11"];
let pending: { remove_position_ids?: string[]; add_packages?: { package_id?: string; position_ids?: string[] }[] } | null = null;
const markets = [{ position_id: "11", label: "BTC perpetual (sample)", asset: 0 }, { position_id: "12", label: "ETH perpetual (sample)", asset: 1 }, { position_id: "15", label: "SOL perpetual (sample)", asset: 5 }];
const candidates = markets.map(m => ({ market: { environment:"mainnet", dex:"", asset_id:m.asset, name:m.label.split(" ")[0] }, compatible:true, sz_decimals:m.asset===0?5:m.asset===1?4:2 }));
let perpDraft: { revision:string; markets:{market:typeof candidates[number]["market"];sz_decimals:number;size_scale_factor:number}[] } | null=null;
let perpConfirmed=false;

const gasOperator="0x1111111111111111111111111111111111111111";
const gasGuardian="0x2222222222222222222222222222222222222222";
let gasValues: GasValues={unit:"ETH",operator_amount:"0.0005",guardian_amount:"0.00025",recipients:[
  {recipient:gasOperator,amount:"0.0005"},{recipient:gasGuardian,amount:"0.00025"},
  {recipient:"0x3333333333333333333333333333333333333333",amount:"0.001"},{recipient:"0x4444444444444444444444444444444444444444",amount:"0.002"},
]};
let gasActive=gasValues.recipients!.map(r=>({...r}));
let gasConfirmed=false;let gasSkipped=false;let gasRevision="sample-gas-1";
const gasStatus=()=>({chain:"base",draft:{chain:"base",values:gasValues,revision:gasRevision,skipped:gasSkipped,confirmed:gasConfirmed?{revision:gasRevision}:null},confirmed_for_current_recipients:gasConfirmed,operator_address:gasOperator,guardian_address:gasGuardian,active:null,package_installed:true,recipient_binding_supported:true,active_permission:{status:"permission_available",library_root:"illustrative",permissions:gasActive.map(r=>({action:r.recipient,recipient:r.recipient,amount_base_units:parseUnits(r.amount,18).toString()}))}});
function perps(): PerpStatus {
  return { chain: "hyperevm", market_binding_supported:true, package_installed: true, can_review: true, unsupported_market_positions: [], markets,
    active: { status: "verified", root: `illustrative-${activeMarkets.join("-")}`, markets: markets.filter(m=>activeMarkets.includes(m.position_id)), market_position_ids: activeMarkets, actions: [
      { name: "deposit", action: "deposit_usdc_for_perp", label: "USDC funding", position_id: "10", group: "deposit" },
      { name: "withdraw", action: "withdraw_usdc_to_evm", label: "USDC withdrawal", position_id: "10", group: "withdraw" },
      ...activeMarkets.map(id => ({ name: `order-${id}`, action: "place_limit_order", label: markets.find(m => m.position_id === id)!.label, position_id: id, group: "trade" })),
    ] } };
}
window.fetch = async (input, init) => {
  const path = String(input); const args = JSON.parse(String(init?.body ?? "{}")); let body: unknown;
  const status = () => ({ chain: "base", package_installed: true, composition_supported: true, confirmed, draft, active: { status: "permission_available", permissions: transfers }, diff: {
    added: draft.entries.filter(e => !transfers.some(a => a.token_address === e.token_address && a.recipient === e.recipient)),
    removed: transfers.filter(e => !draft.entries.some(a => a.token_address === e.token_address && a.recipient === e.recipient)),
  } });
  if (path.includes("get_gas_top_up")) body=gasStatus();
  else if(path.includes("save_gas_top_up_draft")){gasValues=args.values;gasConfirmed=false;gasSkipped=false;gasRevision=`sample-gas-${Date.now()}`;body=gasStatus();}
  else if(path.includes("skip_gas_top_up")){gasSkipped=true;gasConfirmed=false;body=gasStatus();}
  else if (path.includes("get_perp_permissions")) body = perps();
  else if (path.includes("search_perp_markets")) body = { markets:candidates };
  else if (path.includes("save_perp_markets")) { perpDraft={revision:`sample-perp-${Date.now()}`,markets:args.markets.map((m:typeof candidates[number]["market"])=>({market:m,sz_decimals:candidates.find(c=>c.market.asset_id===m.asset_id)!.sz_decimals,size_scale_factor:10**(8-candidates.find(c=>c.market.asset_id===m.asset_id)!.sz_decimals)}))};perpConfirmed=false;body={draft:perpDraft}; }
  else if (path.includes("skip_perp_markets")) {perpConfirmed=false;perpDraft=null;body={skipped:true};}

  else if (path.includes("save_erc20_allowlist")) { draft = { entries: args.entries, revision: `preview-${Date.now()}`, skipped: false }; confirmed = false; body = status(); }
  else if (path.includes("skip_erc20_allowlist")) { draft.skipped = true; body = status(); }
  else if (path.includes("get_erc20_allowlist")) body = status();
  else if (path.includes("compose_root")) { pending = args; body = { tx_builder_json: { preview: true, transactions: [] }, notice: "Illustrative batch. No transaction." }; }
  else if (path.includes("finalize_root_update")) {
    if (pending) {
      // There is no separate confirm step; the batch that ran adopts each saved draft.
      confirmed = !draft.skipped; perpConfirmed = !!perpDraft; gasConfirmed = !gasSkipped;
      activeMarkets = [...activeMarkets.filter(id => !pending?.remove_position_ids?.includes(id)), ...(pending.add_packages?.[0]?.position_ids ?? [])];
      if(perpConfirmed && perpDraft && pending.add_packages?.some(p=>p.package_id==="dialectic/hyperliquid-perps"))activeMarkets=markets.filter(m=>perpDraft!.markets.some(r=>r.market.asset_id===m.asset)).map(m=>m.position_id);
      if (confirmed) transfers = draft.entries;
      if(gasConfirmed && pending.add_packages?.some(p=>p.package_id==="dialectic/gas-top-up"))gasActive=gasValues.recipients??[{recipient:gasOperator,amount:gasValues.operator_amount},{recipient:gasGuardian,amount:gasValues.guardian_amount}];
      pending = null;
    }
    body = { finalization: { finalized: true }, notice: "Preview state only; no chain execution." };
  } else throw new Error("Preview has no external connection.");
  return new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });
};
function Preview() {
  const [view, setView] = useState(new URLSearchParams(location.search).get("tab") ?? "erc20");
  document.documentElement.dataset.theme = new URLSearchParams(location.search).get("theme") === "dark" ? "dark" : "light";
  return <main className="permissions-preview quiet-setup"><header className="quiet-top"><strong className="orbit-wordmark">ORBIT</strong><span>Manage · sample data</span></header>
    <nav className="permission-preview-nav" aria-label="Management sections"><button aria-pressed={view === "gas"} onClick={() => setView("gas")}>Gas</button><button aria-pressed={view === "erc20"} onClick={() => setView("erc20")}>Transfers</button><button aria-pressed={view === "perps"} onClick={() => setView("perps")}>Perps</button></nav>
    {view === "gas" ? <PermissionsPanel safe="preview" chain="base" onPackages={()=>{}}/> : view === "erc20" ? <Erc20PermissionsPanel safe="preview" chain="base" onPackages={() => {}} /> : <PerpPermissionsPanel safe="preview" onPackages={() => {}} />}
  </main>;
}
createRoot(document.getElementById("root")!).render(<Preview />);
