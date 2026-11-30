import { createCipheriv, createDecipheriv, pbkdf2Sync, randomBytes } from "node:crypto";
import { renderToStaticMarkup } from "react-dom/server";
import { it, expect, vi, afterEach } from "vitest";
import { keccak256, toHex } from "viem";
import { privateKeyToAccount } from "viem/accounts";
import { backupPackage, downloadBackupPackage } from "./backupPackage";
import { GatherForm } from "./GatherForm";
import { fundingAmount, fundingMinimum, fundingPrompt } from "./StopFund";
import { Proposer } from "./Proposer";
import { Stepper } from "./Stepper";
import { InitialNetworkChoice } from "./InitialNetworkChoice";
import { PREPARATION_COPY, preparationFailure } from "./envelope";
import type { Stage, WizardState } from "./types";
vi.mock('wagmi',async()=>({WagmiContext:(await import('react')).createContext(undefined),useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));

afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); });
const address = "0x1111111111111111111111111111111111111111";
const stage = (id: string, kind: "done" | "active" | "pending"): Stage => ({ id, label: id, status: { kind }, authority: "auto" });

it("offers new HyperEVM Safes when adding a chain and names HYPE gas", () => {
  const html = renderToStaticMarkup(<InitialNetworkChoice adding networks={[{chain:"hyperevm",chain_id:999,native_symbol:"HYPE",environment:"mainnet",quick_setup:true,requires_setup_plan:true,existing_safe_config:true,note:"Explicit packages and owner export required"}]} selected="hyperevm" busy={false} onSelect={()=>{}} onContinue={()=>{}} />);
  expect(html).toContain("HyperEVM");
  expect(html).toContain("HYPE");
  expect(html).not.toContain("Existing wallet and enabled module required");
  expect(html).not.toMatch(/<button[^>]*disabled=""/);
});

// Failed package work is surfaced in the user's words; the tool's own prose (why, error, result) never reaches the page.
it("surfaces failed package work despite a normal runner stop, in owner words", () => {
  expect(preparationFailure({corridor:{recorded:false,why:"the Safe is on chain but could not be written into config"}})).toBe(PREPARATION_COPY.save_safe);
  // Saved but not activated has its own sentence.
  expect(preparationFailure({corridor:{recorded:true,error:"Deployed Safe was saved but could not be activated."}})).toBe(PREPARATION_COPY.activate_safe);
  expect(preparationFailure({corridor:{recorded:false,error:"config write failed"}})).toBe(PREPARATION_COPY.save_safe);
  expect(preparationFailure({corridor:{recorded:false,why:"no confirmed Safe yet"}})).toBeNull();
  expect(preparationFailure({stopped:"Owner approval needed",corridor:{packages:[{package_id:"starter",ok:false,error:"Signature invalid"}]}})).toBe(PREPARATION_COPY.packages);
  expect(preparationFailure({corridor:{packages:[{ok:true}],composed:{ok:false,error:"Source collision"}}})).toBe(PREPARATION_COPY.instructions);
  expect(preparationFailure({corridor:{composed:{ok:true}}})).toBeNull();
  for(const s of Object.values(PREPARATION_COPY))expect(s).not.toMatch(/config|Signature|collision|corridor|:/);
});

// First setup opens on Connect wallet, in plain words, with nothing else to answer.
it.each([["mainnet"], ["base"]])("starts %s on Connect wallet and omits unrelated questions", (chain) => {
  const html = renderToStaticMarkup(<GatherForm chain={chain} paymentModes={["operator_pays"]} presets={{ unavailable: "No paid presets" }} />);
  expect(html).toContain("Set up your Orbit wallet.");
  expect(html).toContain('data-question="connect"');
  expect(html).toContain("Paste an address instead");
  expect(html).not.toContain('data-question="route"');
  expect(html).not.toContain("RPC URL");
  expect(html).not.toMatch(/approval key/i);
  expect(html).not.toContain(">Plan<");
  expect(html).not.toContain("upgrading later");
});

it("recovers a disposable encrypted V3 key from the combined file alone", () => {
  const key = randomBytes(32), salt = randomBytes(32), iv = randomBytes(16);
  const passphrase = "disposable-test-passphrase";
  const dk = pbkdf2Sync(passphrase, salt, 1024, 32, "sha256");
  const encrypt = createCipheriv("aes-128-ctr", dk.subarray(0, 16), iv);
  const ciphertext = Buffer.concat([encrypt.update(key), encrypt.final()]);
  const addr = privateKeyToAccount(toHex(key)).address;
  const keystore_json = JSON.stringify({ version: 3, address: addr.slice(2).toLowerCase(), crypto: {
    cipher: "aes-128-ctr", cipherparams: { iv: iv.toString("hex") }, ciphertext: ciphertext.toString("hex"),
    kdf: "pbkdf2", kdfparams: { dklen: 32, c: 1024, prf: "hmac-sha256", salt: salt.toString("hex") },
    mac: keccak256(toHex(Buffer.concat([dk.subarray(16), ciphertext]))).slice(2),
  }});
  const bundle = JSON.parse(backupPackage(addr, { passphrase, keystore_json }));
  const c = JSON.parse(bundle.keystore_json).crypto;
  const recoveredDk = pbkdf2Sync(bundle.passphrase, Buffer.from(c.kdfparams.salt, "hex"), c.kdfparams.c, c.kdfparams.dklen, "sha256");
  const encrypted = Buffer.from(c.ciphertext, "hex");
  expect(keccak256(toHex(Buffer.concat([recoveredDk.subarray(16), encrypted]))).slice(2)).toBe(c.mac);
  const decrypt = createDecipheriv(c.cipher, recoveredDk.subarray(0, 16), Buffer.from(c.cipherparams.iv, "hex"));
  const recovered = Buffer.concat([decrypt.update(encrypted), decrypt.final()]);
  expect(recovered).toEqual(key);
  expect(privateKeyToAccount(toHex(recovered)).address).toBe(bundle.address);
});

it("downloads only on explicit invocation and releases the blob URL", async () => {
  vi.useFakeTimers();
  let blob: Blob | null = null;
  const revoke = vi.fn(), click = vi.fn(), remove = vi.fn();
  vi.stubGlobal("URL", { createObjectURL: (b: Blob) => { blob = b; return "blob:test"; }, revokeObjectURL: revoke });
  vi.stubGlobal("document", { body: { appendChild: vi.fn() }, createElement: () => ({ click, remove }) });
  expect(blob).toBeNull();
  downloadBackupPackage(address, { passphrase: "test-only", keystore_json: '{"version":3}' });
  expect(click).toHaveBeenCalledOnce();
  expect(JSON.parse(await (blob as unknown as Blob).text()).passphrase).toBe("test-only");
  vi.runAllTimers();
  expect(revoke).toHaveBeenCalledWith("blob:test");
  expect(remove).toHaveBeenCalledOnce();
  expect(() => downloadBackupPackage(address, { passphrase: "test", keystore_json: "invalid" })).toThrow();
  expect(click).toHaveBeenCalledTimes(1);
});

it("funding uses exact shortfall and rejects another network or wallet", () => {
  const f = { chain: "base", address, asset: "ETH", kind: "gas_reserve", shortfall_wei: "123000000000000" };
  expect(fundingMinimum({ ...f, status: "partial", known_shortfall_wei: "123000000000000" }, "base", address)).toBe("0.000123");
  expect(fundingMinimum({ ...f, status: "partial", known_shortfall_wei: "0" }, "base", address)).toBeNull();
  expect(fundingMinimum({ ...f, status: "partial", known_shortfall_wei: "123" }, "mainnet", address)).toBeNull();
  expect(fundingAmount(f, "base", address)).toBe("0.000123");
  expect(fundingAmount(f, "mainnet", address)).toBeNull();
  expect(fundingAmount(f, "base", "0x2222222222222222222222222222222222222222")).toBeNull();
  expect(fundingAmount({ ...f, shortfall_wei: "0" }, "base", address)).toBe("0");
  expect(fundingAmount({ ...f, status: "partial", shortfall_wei: undefined, known_shortfall_wei: "0" }, "base", address)).toBeNull();
  expect(fundingAmount({ ...f, shortfall_wei: "unknown" }, "base", address)).toBeNull();
  expect(fundingAmount({ ...f, chain: "hyperevm", asset: "HYPE", shortfall_wei: "2500000000000000" }, "hyperevm", address)).toBe("0.0025");
});

it.each([["mainnet", "eth"], ["base", "base"]])("asks for a wallet approval on %s without premature confirmation", (_chain, prefix) => {
  const waiting: Stage = { ...stage("proposer_set", "pending"), status: { kind: "waiting", actor: "user", on: "Add proposer" } };
  // The owner action needs a verified human owner set; without it nothing is offered.
  const approve = <button>Approve with your approval key</button>;
  const html = renderToStaticMarkup(<Proposer stage={waiting} safe={address} operator={address} owners={{operatorIsOwner: false, humanOwnerCount: 1}} approve={approve} />);
  expect(html).toContain("Approve with your approval key"); expect(html).not.toContain(`${prefix}:${address}`);
  expect(renderToStaticMarkup(<Proposer stage={waiting} safe={address} operator={address} approve={approve} />)).not.toContain("Approve with your approval key");
  expect(html).toContain("you still approve"); expect(html).toContain("Waiting for Safe");
  expect(html).not.toContain("registration confirmed");
  expect(renderToStaticMarkup(<Proposer stage={stage("proposer_set", "active")} safe={address} operator={address} approve={approve} />)).not.toContain("Approve with your approval key");
});

it("moves the active step forward and preserves completed checks", () => {
  const state: WizardState = { stages: [stage("operator_ready", "done"), stage("safe_deployed", "active"), stage("module_deployed", "pending")], current_stage_id: "safe_deployed", complete: false, operator: address, safe: null, tier: "free", first_swap: null, payment_modes: ["operator_pays"] };
  expect(renderToStaticMarkup(<Stepper state={state} />)).toContain('data-stage="safe_deployed" data-status="active" data-state="current"');
  state.stages[1] = stage("safe_deployed", "done"); state.stages[2] = stage("module_deployed", "active"); state.current_stage_id = "module_deployed";
  const after = renderToStaticMarkup(<Stepper state={state} />);
  expect(after).toContain('data-stage="safe_deployed" data-status="done" data-state="done"');
  expect(after).toContain('data-stage="module_deployed" data-status="active" data-state="current"');
});

// The page shows the one amount Orbit formats for the agent too (`send_amount`), never a second rounding of its own.
it('shows the known additional minimum above the default, as the same amount the agent is given',()=>{
 const address='0x'+'1'.repeat(40);
 const f={chain:'base',address,asset:'ETH',kind:'gas_reserve',balance_wei:'0',status:'partial' as const,known_shortfall_wei:'4413816307337612',recommended_initial_wei:'500000000000000',recommendation_asset:'ETH',send_amount:'0.0045'};
 expect(fundingPrompt(f,'base',address)).toEqual({amount:'At least 0.0045 ETH',note:'Known additional funding · Some costs unpriced'});
 expect(fundingPrompt({...f,known_shortfall_wei:'5320000000000000',send_amount:'0.0054'},'base',address).amount).toBe('At least 0.0054 ETH');
 expect(fundingPrompt({...f,known_shortfall_wei:'100000000000000',send_amount:'0.0005'},'base',address).amount).toBe('0.0005 ETH');
 expect(fundingPrompt({...f,balance_wei:'5000000000000000',known_shortfall_wei:'100000000000000',send_amount:'0.0001'},'base',address).amount).toBe('At least 0.0001 ETH');
 // Without Orbit's amount there is no figure of the page's own making.
 expect(fundingPrompt({...f,send_amount:undefined},'base',address).amount).toBeNull();
 expect(fundingPrompt({...f,status:undefined,shortfall_wei:'0',send_amount:undefined},'base',address).amount).toBe('0 ETH');
 expect(fundingPrompt(f,'mainnet',address).amount).toBeNull();
 expect(fundingPrompt({...f,unavailable:'Funding estimate timed out'},'base',address).amount).toBeNull();
});

it('uses only fresh scoped HYPE suggestions and preserves known funding shortfalls',()=>{
 vi.useFakeTimers();vi.setSystemTime(new Date(100_000));
 const f={chain:'hyperevm',address,asset:'HYPE',kind:'gas_reserve',balance_wei:'0',status:'partial' as const,known_shortfall_wei:'1000000000000000',recommended_initial_wei:'37500000000000000',recommendation_asset:'HYPE',recommendation_source:'https://api.hyperliquid.xyz/info',recommendation_expires_at_ms:120_000,send_amount:'0.0375'};
 expect(fundingPrompt(f,'hyperevm',address).amount).toBe('0.0375 HYPE');
 expect(fundingPrompt({...f,known_shortfall_wei:'50000000000000000',send_amount:'0.05'},'hyperevm',address).amount).toBe('At least 0.05 HYPE');
 expect(fundingPrompt({...f,balance_wei:'1'},'hyperevm',address).amount).toBe('At least 0.0375 HYPE');
 // An expired or unavailable conversion shows the known part again, with a plain reason, instead of no amount.
 vi.setSystemTime(new Date(121_000));
 expect(fundingPrompt(f,'hyperevm',address).amount).toBeNull();
 const known={...f,known_shortfall_amount:'0.001'};
 expect(fundingPrompt(known,'hyperevm',address)).toEqual({amount:'At least 0.001 HYPE',note:'HYPE price unavailable · Only the part already known'});
 vi.setSystemTime(new Date(100_000));
 const unavailable={...f,send_amount:undefined,recommended_initial_wei:undefined,recommendation_unavailable:'Fresh ETH/HYPE conversion unavailable',known_shortfall_amount:'0.001'};
 expect(fundingPrompt(unavailable,'hyperevm',address)).toEqual({amount:'At least 0.001 HYPE',note:'HYPE price unavailable · Only the part already known'});
 // With the price unavailable and nothing known yet, no figure at all (never "0 HYPE"), and the amount is said to be unknown, as the agent says.
 const nothingKnown={...unavailable,known_shortfall_wei:'0',shortfall_wei:'0',known_shortfall_amount:undefined};
 expect(fundingPrompt(nothingKnown,'hyperevm',address)).toEqual({amount:null,note:'HYPE price unavailable · The amount is not known yet'});
 expect(fundingPrompt(f,'base',address).amount).toBeNull();
});
