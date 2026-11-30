import { afterEach, describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { consoleCall } from "../api";
import { PackageSelection, STARTER_PACKAGES_LEDE, onboardingOffer, persistPackageSelection, readPackageSelection, removedPackagesLine, selectedPackages } from "./PackageSelection";
vi.mock("../api",async original=>({...await original<typeof import("../api")>(),consoleCall:vi.fn()}));

const REQUIRED_PACKAGES = ["dialectic/starter-kit", "dialectic/basic-ops-subscribe"];
const OPTIONAL_PACKAGES = ["dialectic/gas-top-up", "dialectic/erc20-transfers"];
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});
describe("required and explicitly selected packages",()=>{
  it.each([[], [OPTIONAL_PACKAGES[0]], [OPTIONAL_PACKAGES[1]], OPTIONAL_PACKAGES].map(optional=>({optional})))("preserves required packages for optional choices %j",({optional})=>{
    expect(selectedPackages(optional,REQUIRED_PACKAGES)).toEqual([...REQUIRED_PACKAGES,...optional]);
  });
  it("preserves explicitly selected venue packages without duplicates",()=>{
    expect(selectedPackages([OPTIONAL_PACKAGES[0],OPTIONAL_PACKAGES[0],"dialectic/eth-yield",REQUIRED_PACKAGES[0]],REQUIRED_PACKAGES)).toEqual([...REQUIRED_PACKAGES,OPTIONAL_PACKAGES[0],"dialectic/eth-yield"]);
  });
  it("shows only the required rows, as included facts, until the catalog has answered",()=>{
    const html=renderToStaticMarkup(<PackageSelection chain="base" required={REQUIRED_PACKAGES} selected={[]} onSelected={()=>{}} onAvailability={()=>{}}/>);
    expect(html).toContain("Starter Kit");expect(html).toContain("Subscription Payment Rail");
    expect(html).not.toContain("Gas Top Up");expect(html).not.toContain("Token Transfers");
    // The required packages are one "Always included" line, not rows.
    expect(html.match(/data-included="true"/g)).toHaveLength(1);
    expect(html).toContain("Always included: Starter Kit, Subscription Payment Rail.");
    expect(html).not.toContain("checkbox");expect(html).not.toContain("Required");
    expect(html).toContain("Checking available packages");
    expect(html).not.toContain("More packages");
    expect(STARTER_PACKAGES_LEDE).toContain("paid strategies come later, from Packages");
  });
  it("persists the selected optional ids separately for each chain, including deselection",()=>{
    const store=new Map<string,string>();
    vi.stubGlobal("sessionStorage",{getItem:(key:string)=>store.get(key)??null,setItem:(key:string,value:string)=>store.set(key,value)});
    persistPackageSelection("base",[...OPTIONAL_PACKAGES,OPTIONAL_PACKAGES[0]]);
    persistPackageSelection("eth",[OPTIONAL_PACKAGES[1]]);
    expect(readPackageSelection("base")).toEqual(OPTIONAL_PACKAGES);
    expect(readPackageSelection("eth")).toEqual([OPTIONAL_PACKAGES[1]]);
    expect(readPackageSelection("op")).toEqual([]);
    persistPackageSelection("base",[]);
    expect(readPackageSelection("base")).toEqual([]);
    expect(readPackageSelection("eth")).toEqual([OPTIONAL_PACKAGES[1]]);
  });
  it("handles corrupt or unavailable storage without a selection",()=>{
    for(const raw of ["not-json", "null", "{}", "[1,{}]"]) {
      vi.stubGlobal("sessionStorage",{getItem:()=>raw});expect(readPackageSelection("base")).toEqual([]);
    }
    vi.stubGlobal("sessionStorage",{getItem:()=>{throw Error("unavailable");},setItem:()=>{throw Error("unavailable");}});
    expect(readPackageSelection("base")).toEqual([]);expect(()=>persistPackageSelection("base",OPTIONAL_PACKAGES)).not.toThrow();
  });
});

it("uses backend mainnet requirements and preserves both optional packages plus venues",()=>{
  const mainnet=["dialectic/starter-kit"];
  const selected=selectedPackages([...OPTIONAL_PACKAGES,"dialectic/eth-yield"],mainnet);
  expect(selected).toEqual([...mainnet,...OPTIONAL_PACKAGES,"dialectic/eth-yield"]);
  expect(selected).not.toContain("dialectic/basic-ops-subscribe");
  const html=renderToStaticMarkup(<PackageSelection chain="mainnet" required={mainnet} selected={[]} onSelected={()=>{}} onAvailability={()=>{}}/>);
  expect(html).not.toContain("Subscription Payment Rail");
  expect(html.match(/data-included="true"/g)).toHaveLength(1);
});
it("does not guess requirements while backend readiness is unavailable",()=>{
  const html=renderToStaticMarkup(<PackageSelection chain="mainnet" selected={[]} onSelected={()=>{}} onAvailability={()=>{}}/>);
  expect(html).toContain("Checking required packages");
  expect(html).not.toContain("checkbox");
});

it("explicit scoped Back waits for catalog access and survives confirmed-plan hydration", async () => {
  const { showPackageSelection } = await import("./PackageSelection");
  expect(showPackageSelection("base:safe-a", null, "confirmed plan", false)).toBe(false);
  expect(showPackageSelection("base:safe-a", "base:safe-a", null, false)).toBe(false);
  expect(showPackageSelection("base:safe-a", "base:safe-a", "rehydrated confirmed plan", false)).toBe(false);
  expect(showPackageSelection("base:safe-a", "base:safe-a", "rehydrated confirmed plan", true)).toBe(true);
  expect(showPackageSelection("base:safe-b", "base:safe-a", "confirmed plan", false)).toBe(false);
  expect(showPackageSelection("base:safe-a", null, "accepted on Continue", false)).toBe(false);
});

// Onboarding offers the signed free tier and nothing else; there is no toggle to reach paid packages,
// and one sentence says where they come from.
const CATALOG=[
  {package_id:"dialectic/starter-kit",name:"Starter Kit",chains:[8453],access_min_tier:"free"},
  {package_id:"dialectic/basic-ops-subscribe",name:"Subscription Payment Rail",chains:[8453],access_min_tier:"free"},
  {package_id:"dialectic/gas-top-up",name:"Gas Top Up",chains:[8453],access_min_tier:"free"},
  {package_id:"dialectic/erc20-transfers",name:"Token Transfers",chains:[8453],access_min_tier:"free"},
  {package_id:"dialectic/eth-yield",name:"ETH Yield",chains:[8453],access_min_tier:"basic"},
  {package_id:"dialectic/borrow",name:"Borrow",chains:[8453],access_min_tier:"pro"},
  {package_id:"dialectic/undeclared",name:"Undeclared",chains:[8453],access_min_tier:null},
  {package_id:"dialectic/elsewhere",name:"Elsewhere",chains:[1],access_min_tier:"free"},
];
async function mountOnboarding(selected:string[],onSelected=vi.fn(),onAvailability=vi.fn()){
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==="list_packages")return {packages:CATALOG,unpinned_curators:[]};throw new Error("Unexpected "+name);});
  await act(async()=>{view=create(<PackageSelection chain="base" required={REQUIRED_PACKAGES} selected={selected} onSelected={onSelected} onAvailability={onAvailability}/>);});
  return {html:JSON.stringify(view!.toJSON()),onSelected,onAvailability};
}
it("onboardingOffer reads the free tier from the signed manifest, nothing hard-coded",()=>{
  expect(onboardingOffer(CATALOG.map(p=>({id:p.package_id,name:p.name,minTier:p.access_min_tier})))).toEqual(["dialectic/starter-kit","dialectic/basic-ops-subscribe","dialectic/gas-top-up","dialectic/erc20-transfers","dialectic/elsewhere"]);
});
it("a paid-tier manifest never appears in the onboarding selection; the subscription rail and the free working kit do",async()=>{
  const {html,onAvailability}=await mountOnboarding([]);
  for(const free of ["Starter Kit","Subscription Payment Rail","Gas Top Up","Token Transfers"])expect(html).toContain(free);
  for(const paid of ["ETH Yield","Borrow","dialectic/eth-yield","dialectic/borrow"])expect(html).not.toContain(paid);
  expect(html).not.toContain("Undeclared");
  expect(html).not.toContain("More packages");
  expect(onAvailability).toHaveBeenLastCalledWith(true);
  // Required packages are one "Always included" line (no checkbox); without the setup default the two free optional rows are unchecked.
  expect(view!.root.findAllByProps({"data-included":true})).toHaveLength(1);
  const boxes=view!.root.findAllByType("input");
  expect(boxes.map(b=>[b.props.disabled,b.props.checked])).toEqual([[false,false],[false,false]]);
  expect(html).not.toContain(removedPackagesLine("base"));
});
it("a paid package carried in from storage or an earlier plan is dropped, and one line says so",async()=>{
  const {onSelected,onAvailability}=await mountOnboarding(["dialectic/gas-top-up","dialectic/eth-yield"]);
  expect(onSelected).toHaveBeenLastCalledWith(["dialectic/gas-top-up"]);
  expect(onAvailability).toHaveBeenLastCalledWith(false);
  await act(async()=>{view!.update(<PackageSelection chain="base" required={REQUIRED_PACKAGES} selected={["dialectic/gas-top-up"]} onSelected={onSelected} onAvailability={onAvailability}/>);});
  expect(JSON.stringify(view!.toJSON())).toContain("A package you chose earlier is no longer available on Base and was removed.");
  expect(onAvailability).toHaveBeenLastCalledWith(true);
});
it("a catalog that cannot be read shows one sentence, Try again as the primary, and no raw reason",async()=>{
  const onLoadFailed=vi.fn();
  vi.mocked(consoleCall).mockRejectedValueOnce(new Error("HTTP 503 catalog unavailable {\"code\":\"x\"}")).mockResolvedValueOnce({packages:CATALOG,unpinned_curators:[]});
  await act(async()=>{view=create(<PackageSelection chain="base" required={REQUIRED_PACKAGES} selected={[]} onSelected={vi.fn()} onAvailability={vi.fn()} onLoadFailed={onLoadFailed}/>);});
  let html=JSON.stringify(view!.toJSON());
  expect(html).toContain("Package details could not be loaded.");expect(onLoadFailed).toHaveBeenLastCalledWith(true);
  const primaries=view!.root.findAllByType("button").filter(b=>b.props.className==="wz-primary");
  expect(primaries.map(b=>b.children.join(""))).toEqual(["Try again"]);
  expect(html).not.toContain("Technical details");expect(html).not.toContain("catalog unavailable");
  await act(async()=>primaries[0].props.onClick());
  html=JSON.stringify(view!.toJSON());
  expect(html).not.toContain("could not be loaded");expect(html).toContain("Gas Top Up");expect(onLoadFailed).toHaveBeenLastCalledWith(false);
});
it("Manage's own selection still lists every signed package for the chain",async()=>{
  vi.mocked(consoleCall).mockImplementation(async()=>({packages:CATALOG,unpinned_curators:[]}));
  await act(async()=>{view=create(<PackageSelection chain="base" required={[]} selected={[]} onSelected={vi.fn()} onAvailability={vi.fn()} showAll/>);});
  const html=JSON.stringify(view!.toJSON());
  expect(html).toContain("ETH Yield");expect(html).toContain("Borrow");expect(html).toContain("Undeclared");
  expect(html).not.toContain("Elsewhere");expect(html).not.toContain("Included");
});


// On a first visit every offered package starts selected except token transfers, which the user opts into.
it("selects every offered package by default except token transfers, once",async()=>{
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==="list_packages")return {packages:CATALOG,unpinned_curators:[]};throw new Error("Unexpected "+name);});
  const onSelected=vi.fn();
  await act(async()=>{view=create(<PackageSelection chain="base" required={REQUIRED_PACKAGES} selected={[]} onSelected={onSelected} onAvailability={vi.fn()} selectByDefault/>);});
  const picked=onSelected.mock.calls[onSelected.mock.calls.length-1]?.[0] as string[];
  expect(picked).toContain("dialectic/gas-top-up");
  expect(picked).not.toContain("dialectic/erc20-transfers");
  for(const required of REQUIRED_PACKAGES)expect(picked).not.toContain(required);
});
// The defaults are reported once, so setup can take them without showing this screen.
it("reports the defaults it picked, once",async()=>{
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==="list_packages")return {packages:CATALOG,unpinned_curators:[]};throw new Error("Unexpected "+name);});
  const onDefaulted=vi.fn();
  await act(async()=>{view=create(<PackageSelection chain="base" required={REQUIRED_PACKAGES} selected={[]} onSelected={vi.fn()} onAvailability={vi.fn()} selectByDefault onDefaulted={onDefaulted}/>);});
  expect(onDefaulted).toHaveBeenCalledOnce();
  expect(onDefaulted.mock.calls[0][0]).toContain("dialectic/gas-top-up");
  expect(onDefaulted.mock.calls[0][0]).not.toContain("dialectic/erc20-transfers");
});
