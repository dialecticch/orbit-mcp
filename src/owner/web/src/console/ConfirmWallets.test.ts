// The wallets confirmation reads plainly and stays one press.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const src = (p: string) => readFileSync(join(__dirname, "..", p), "utf8");

describe("confirm wallets", () => {
  it("is one press on the Safe settings page", () => {
    const panel = src("console/SafeSettingsPanel.tsx");
    expect(panel).toContain("owners_record==='needs_confirmation'");
    expect(src("console/ConfirmWallets.tsx")).toContain("Confirm these approval keys");
  });
  it("posts to the owner route and carries the signature only when asked", () => {
    const api = src("api.ts");
    expect(api).toContain("/wallets/confirm");
    expect(api).toContain("signer_address:signerAddress");
    expect(src("console/ConfirmWallets.tsx")).toContain("onSigned(await signMessageAsync({message}),address)");
  });
  it("uses plain words", () => {
    const words = src("console/ConfirmWallets.tsx");
    for (const w of ["co-owner", "RPC", "pin", "EIP"]) expect(words).not.toContain(w);
  });
});
