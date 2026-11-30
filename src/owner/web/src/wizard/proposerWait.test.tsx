import {vi} from 'vitest';
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Proposer } from "./Proposer";
import type { Stage } from "./types";
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));

// A Safe that Safe's service has not indexed yet is a wait, and reads as one. Owners still loading are not owners that
// could not be read.
const safe = "0x" + "2".repeat(40), operator = "0x" + "3".repeat(40);
const stage = (status: Stage["status"]): Stage => ({ id: "proposer_set", label: "Register the operator as proposer", status, authority: "needs_owner_signature" } as Stage);
const notIndexed = stage({ kind: "could_not_observe", why: "the tx-service has not indexed it yet", actor: "curator", code: "not_indexed" } as Stage["status"]);

describe("the proposer stop while Safe's service catches up", () => {
  it("says it is waiting for the service, with no misleading Safe app link", () => {
    const html = renderToStaticMarkup(<Proposer stage={notIndexed} safe={safe} operator={operator} owners={{ operatorIsOwner: false, humanOwnerCount: 2 }}/>);
    expect(html).toContain("Waiting for Safe’s service to see your new wallet. This usually takes a minute.");
    expect(html).not.toContain("app.safe.global");
    expect(html).not.toContain("unknown");
    expect(html).not.toContain("Proposer verification unavailable");
    expect(html).not.toContain("data-service-down");
  });

  it("shows reading, not a failure, while the owners are still loading", () => {
    const unknown = stage({ kind: "could_not_observe", why: "x", actor: "curator" } as Stage["status"]);
    const loading = renderToStaticMarkup(<Proposer stage={unknown} safe={safe} operator={operator} owners={null} ownersLoading/>);
    expect(loading).not.toContain("could not be read");
    expect(loading).not.toContain("Could not verify who controls your wallet");
    expect(loading).toContain("Checking who controls your wallet");
    // Once the read has really come back without owners, the failure shows.
    const failed = renderToStaticMarkup(<Proposer stage={unknown} safe={safe} operator={operator} owners={null}/>);
    expect(failed).toContain("Could not verify who controls your wallet");
  });
});
