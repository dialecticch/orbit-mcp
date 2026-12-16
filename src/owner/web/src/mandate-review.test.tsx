import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { Proposal } from "./api";
vi.mock("wagmi", () => ({
  useAccount: () => ({address:"0x1111111111111111111111111111111111111111",isConnected:true}),
  useSignMessage: () => ({signMessageAsync:vi.fn(),isPending:false}),
}));
vi.mock("@rainbow-me/rainbowkit", () => ({ConnectButton:() => null}));
vi.mock("./api", () => ({approve:vi.fn(),getOwners:vi.fn()}));
import { SignCeremony } from "./components/SignCeremony";
import { MandateView, fieldName, fieldValue } from "./components/MandateView";
import { DegradedSign } from "./components/DegradedSign";
const proposal:Proposal={id:"review-fixture",machine:"test",mandate_toml:"",diff_json:"{}",created_unix:0,expires_unix:4102444800,status:"pending",message_to_sign:"makinaX mandate activation\nmachine: test\nmandate_keccak: 0x1234",rows:[{label:"Per-transaction cap",value:"$100"}]};
function wallet(p:Proposal) {return renderToStaticMarkup(<SignCeremony proposal={p} wcConfigured={false} onBusy={()=>{}}/>);}
function degraded(p:Proposal) {return renderToStaticMarkup(<DegradedSign error={new Error("Wallet unavailable")} pending={{proposals:[p],confirmations:[]} as any} onBusy={()=>{}}/>);}
const signButton=(html:string)=>html.match(/<button[^>]*>Sign with your approval key<\/button>/)?.[0];
describe("readable mandate terms are required on both signing surfaces",()=>{
  it.each([
    {name:"missing terms",rows:undefined},
    {name:"empty terms",rows:[]},
    {name:"failed decoding",rows:proposal.rows,rows_error:"Cannot decode these terms"},
  ])("blocks wallet and paste for $name even with a signing message",({name,...change})=>{
    const p={...proposal,...change};
    const normal=wallet(p);
    expect(signButton(normal)).toContain("disabled");
    for(const html of [normal,degraded(p)]){
      expect(html).toContain('role="alert"');
      expect(html).toContain("nothing safe to sign");
      expect(html).not.toContain("Approve with another wallet");
      expect(html).not.toContain("<summary>Exact message</summary>");
      expect(html).not.toContain("review the raw mandate below");
    }
  });
  it("retains wallet and external signing when the exact terms are readable",()=>{
    const normal=wallet(proposal);
    expect(signButton(normal)).toBeDefined();
    expect(signButton(normal)).not.toContain("disabled");
    for(const html of [normal,degraded(proposal)]){
      expect(html).toContain("$100");
      expect(html).toContain("Approve with another wallet");
      expect(html).not.toContain("<summary>Exact message</summary>");
      expect(html).not.toContain("Signing is disabled");
    }
  });
});

// What changes comes first, tagged by the backend classifier, and the
// headline counts it; the settings table, feeds and exact message sit behind
// Details; the pill, the config note and the actor lines are gone.
describe("the sign screen says what changes before anything else",()=>{
  it("counts the changes and the loosenings in one sentence and tags each row",()=>{
    const diff={changes:[{field:"caps.per_tx",from:"100",to:"200",loosening:true,tightening:false},{field:"caps.max_perp_leverage",from:"<none>",to:"2.00",loosening:false,tightening:true},{field:"review.expiry_multiplier",from:"6",to:"9",loosening:false,tightening:false}],loosenings:["caps.per_tx: 100 → 200"],tightenings:["caps.max_perp_leverage: <none> → 2.00"]};
    const html=wallet({...proposal,schema:"g1",diff_json:JSON.stringify(diff),rows:[{label:"Mandate version",value:"7"},...(proposal.rows??[])]});
    expect(html).toContain("Approve mandate v7.");
    expect(html).toContain("3 settings change; 1 of them loosens what your agent may do.");
    expect(html.indexOf('data-what-changes')).toBeLessThan(html.indexOf('<summary>All settings in v7</summary>'));
    expect(html).toContain("Most per action");
    // The left side is signed, the right side is what this proposal asks for; the header says it awaits the signature, so the
    // rows don't repeat it.
    expect(html).toContain('100 <span class="drawn-glyph" data-glyph="right">→</span> 200');expect(html).toContain('>loosens</span>');
    expect(html).toContain("Perp leverage cap");expect(html).toContain('No cap <span class="drawn-glyph" data-glyph="right">→</span> 2.00');expect(html).toContain('>tightens</span>');
    expect(html).not.toContain("Awaiting your signature ·");
    expect(html).toContain("Review expiry");expect(html).toContain('>changes</span>');
    expect(html).toContain("Applies to all your wallets");
    for(const gone of ["GLOBAL (G1)","wc_project_id","wasted signature","Your move","Ours. This is a bug"])expect(html).not.toContain(gone);
    expect(html).toContain("<summary>Sign another way</summary>");
  });
  it("a first activation says so instead of counting loosenings",()=>{
    const diff={changes:[{field:"caps.per_tx",from:"<none>",to:"100",loosening:false,tightening:false},{field:"caps.daily_deployment",from:"<none>",to:"1000",loosening:false,tightening:false}],loosenings:[],tightenings:[]};
    const html=wallet({...proposal,diff_json:JSON.stringify(diff)});
    expect(html).toContain("First mandate: 2 settings set.");expect(html).not.toContain("nothing loosens");
  });
  it("says nothing loosens when no row loosens",()=>{
    const diff={changes:[{field:"caps.per_tx",from:"200",to:"100",loosening:false,tightening:true}],loosenings:[],tightenings:["caps.per_tx: 200 → 100"]};
    const html=wallet({...proposal,diff_json:JSON.stringify(diff)});
    expect(html).toContain("1 setting changes; nothing loosens.");
  });
});

describe("plain caps with no value read as a limit that is not set", () => {
  it("says No limit for caps and keeps the words that carry their own meaning", () => {
    expect(fieldValue("global.caps.per_tx", "<none>")).toBe("No limit");
    expect(fieldValue("chains.base.max_actions_per_hour", "<none>")).toBe("No limit");
    expect(fieldValue("review.quiet_hours", "<none>")).toBe("None");
    expect(fieldValue("global.caps.per_tx", "<none>")).not.toBe("Not set");
  });
});

describe("every signed row has a readable name", () => {
  it.each([
    "staleness.l2_policy", "circuit_breaker.bleed_threshold", "circuit_breaker.window_cooldown_multiple",
    "circuit_breaker.max_bleeding_actions", "circuit_breaker.max_window_loss_bps_of_nav",
    "circuit_breaker.retrip_escalation_window_s", "scope.allow_debt_positions", "scope.denied_position_ids",
    "caps.per_token", "caps.per_target", "caps.per_target_daily", "mandate.safes", "auto_renew",
  ])("%s is named, not spelled out from its id", (field) => {
    expect(fieldName(field)).not.toBe(field.replace(/[._]/g, " "));
  });
});

// A missing or unreadable diff never reads as "No settings change"; a real empty diff still does.
describe("what changes, when the diff can't be read",()=>{
  const unreadable="What changes couldn’t be read; check All settings below.";
  it.each([
    {name:"empty",diff_json:""},
    {name:"truncated",diff_json:'{"changes":[{"field":"caps.per'},
    {name:"not an object",diff_json:"null"},
  ])("says it couldn't be read for an $name diff",({diff_json})=>{
    const html=wallet({...proposal,diff_json});
    expect(html).toContain(unreadable);
    expect(html).not.toContain("No settings change");
  });
  it("still reads a valid diff with no changes as no change",()=>{
    const html=wallet({...proposal,diff_json:'{"changes":[]}'});
    expect(html).toContain("No settings change");
    expect(html).not.toContain("couldn’t be read; check All settings");
  });
});

// A first mandate reads as plain settings, one value each, with no arrows or tags.
it("a first mandate's rows are plain values",()=>{
  const diff={changes:[{field:"caps.per_tx",from:"<none>",to:"100",loosening:false,tightening:false},{field:"cadence.max_actions_per_day",from:"<none>",to:"10",loosening:false,tightening:false}],loosenings:[],tightenings:[]};
  const html=renderToStaticMarkup(<MandateView proposal={{...proposal,schema:"g1",diff_json:JSON.stringify(diff)} as never}/>);
  expect(html).toContain("Most per action");
  expect(html).not.toMatch(/→|No limit|Awaiting your signature|class="pill/);
});
// Overnight (owner: less on screen): a first mandate shows the main caps up front; the rest is behind All settings.
it("a first mandate shows the main caps up front, the rest behind All settings",()=>{
  const field=(f:string,to:string)=>({field:f,from:"<none>",to,loosening:false,tightening:false});
  const diff={changes:[field("caps.per_tx","100"),field("caps.daily_deployment","250"),field("caps.max_position_concentration_pct","20"),field("caps.max_protocol_concentration_pct","30"),field("caps.max_perp_leverage","1.00"),field("staleness.l1_after_s","600"),field("breaker.window_h","4")],loosenings:[],tightenings:[]};
  const html=renderToStaticMarkup(<MandateView proposal={{...proposal,schema:"g1",diff_json:JSON.stringify(diff)} as never}/>);
  const upFront=html.slice(0,html.indexOf("<details"));
  for(const name of ["Most per action","Most per day","Most in one holding","Most with one provider","Perp leverage cap"])expect(upFront).toContain(name);
  expect(upFront).not.toContain("Data stale after");
  expect(upFront).not.toContain("Breaker window");
});
