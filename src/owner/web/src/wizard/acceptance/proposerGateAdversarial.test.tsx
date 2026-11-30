import {vi} from 'vitest';
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Proposer, ownerVerdict } from "../Proposer";
import { dominantSetupScreen } from "../Wizard";
import type { BatchPrerequisites } from "../../api";
import type { Stage } from "../types";
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));

const safe = "0x1111111111111111111111111111111111111111";
const operator = "0x2222222222222222222222222222222222222222";
const waiting: Stage = { id: "proposer_set", label: "Proposer", authority: "auto", status: { kind: "waiting", on: "owner", actor: "user" } } as unknown as Stage;
const couldNot: Stage = { id: "proposer_set", label: "Proposer", authority: "auto", status: { kind: "could_not_observe", why: "rpc timeout", actor: "kit" } } as unknown as Stage;
const render = (stage: Stage, owners: { operatorIsOwner: boolean | null; humanOwnerCount: number | null } | null) =>
  renderToStaticMarkup(<Proposer stage={stage} safe={safe} operator={operator} owners={owners} />);

describe("acceptance adversarial: proposer gate under bad or contradictory owner facts", () => {
  it("owner read failed or timed out: no settings link, no address to add, verdict unknown", () => {
    for (const owners of [null, { operatorIsOwner: null, humanOwnerCount: null }]) {
      expect(ownerVerdict(owners)).toBe("unknown");
      for (const stage of [waiting, couldNot]) {
        const html = render(stage, owners);
        expect(html).not.toContain("href=");
        expect(html).not.toContain("Approve Orbit’s proposal key once");
        expect(html).toContain("Could not verify who controls your wallet");
      }
    }
  });
  it("operator still owner while indexing says registered: nothing for the human", () => {
    const owners = { operatorIsOwner: true, humanOwnerCount: 2 };
    expect(ownerVerdict(owners)).toBe("operator");
    for (const stage of [waiting, couldNot]) {
      const html = render(stage, owners);
      expect(html).not.toContain("href=");
      expect(html).toContain("nothing for you to do");
      expect(html).not.toContain("Approve Orbit’s proposal key once");
    }
  });
  it("verified human owners, threshold above one: instruction allowed, no threshold claim", () => {
    const html = render(waiting, { operatorIsOwner: false, humanOwnerCount: 3 });
    // One owner approves Orbit's proposal key once, whatever the threshold.
    expect(html).toContain("Approve Orbit’s proposal key once");
    expect(html).not.toContain("app.safe.global/settings");
    expect(html).toContain("you still approve them");
    expect(html).not.toMatch(/threshold/i);
  });
  it("operator gone but zero human owners: unknown, never an instruction", () => {
    expect(ownerVerdict({ operatorIsOwner: false, humanOwnerCount: 0 })).toBe("unknown");
    expect(render(waiting, { operatorIsOwner: false, humanOwnerCount: 0 })).not.toContain("href=");
  });
  it("handoff unknown dominates the ownership stage with no transaction sent", () => {
    const prereq: BatchPrerequisites = { safe_address: safe, credential_saved: false, execution_confirmed: false, machine: "m", chain: "base",
      missing_packages: [], packages_ready: false, composition_available: false, can_generate: false, next: "",
      handoff: { state: "unknown", operator_is_owner: null, human_owner_count: null }, credential: { state: "missing", checked_safe: safe, curator: "dialectic" } };
    expect(dominantSetupScreen(prereq, "ownership_transferred", { integrationCredential: true })).toBe("handoff_unknown");
    expect(dominantSetupScreen(prereq, "batch_proposed", { integrationCredential: true })).not.toBe("handoff_unknown");
  });
});
