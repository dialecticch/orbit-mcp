import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { SettingsApproval, SETTINGS_UNREADABLE, readSettingsReview, settingsBlocked, settingsSaved, type SettingsReview } from "./SettingsApproval";
import { SetupEffects } from "../wizard/SetupEffects";
import { approvalReview, ApprovalCovers } from "../console/OwnerPermissionUpdate";
import { PendingChangesPanel, pendingChangesModel, type CheckoutDraft, type CheckoutReview, type CheckoutReviewState, type CheckoutScope, type PendingChangesPanelProps } from "../console/PendingChangesPanel";
import { gasChoiceComplete, type GasStatus } from "../wizard/GasTopUp";
import { allowlistChoiceComplete, type AllowlistStatus } from "../wizard/Erc20Allowlist";

const UNREADABLE_HTML = SETTINGS_UNREADABLE.replace(/'/g, "&#x27;");
const LEAD = "When you sign this transaction in your Safe, a Safe smart wallet that you control, you also approve the settings below. You won't be asked to confirm them separately.";
const review: SettingsReview = {
  digest: `0x${"a".repeat(64)}`, root: `0x${"b".repeat(64)}`,
  entries: [{ kind: "gas_top_up", chain: "base", revision: "0xr", approval: "with_this_batch", position_ids: ["1"], removed_position_ids: [], leaf_digest: `0x${"c".repeat(64)}` }],
  owner_text: {
    heading: "Settings you approve with this transaction", lead: LEAD,
    sections: [
      { kind: "gas_top_up", title: "Gas top-ups on Base", rows: [
        { text: `0.0005 ETH each time to your agent wallet 0x${"1".repeat(40)}`, status: "added" },
        { text: `0.00025 ETH each time to your guardian wallet 0x${"2".repeat(40)}`, status: "kept" },
        { text: `0.001 ETH each time to the wallet 0x${"3".repeat(40)}`, status: "changed" },
        { text: `No more gas top-ups to 0x${"4".repeat(40)}.`, status: "removed" },
      ], note: "Each amount is sent per top-up, as often as needed. It is not a total. Receiving top-ups gives no control over your Safe." },
      { kind: "token_transfers", title: "Token transfers on Base", rows: [], note: "Token transfers on Base: not changed by this approval." },
    ],
  },
  relay: "Show owner_text to the user with this batch, word for word.",
};

describe("settings approved with the batch (#134)", () => {
  it("says a copied wait once: in plain view when its section is folded, else inside the section", () => {
    const line = "Wait between actions of the same kind: 2 minutes, copied from another wallet of yours.";
    const wait = { kind: "module_cooldowns", title: "Wait between actions", rows: [{ text: "At most one swap every 2 minutes", status: "added" as const }] };
    const page = (note: unknown, part?: "plain" | "folded", kind = wait.kind) => renderToStaticMarkup(<SettingsApproval chain={999} part={part}
      value={{ ...review, entries: [{ ...review.entries[0], kind }], owner_text: { ...review.owner_text!, sections: [{ ...wait, kind, note }] } }} />);
    const both = `${line}\nYour signature turns this on.`, own = "<p class=\"small\">Your signature turns this on.</p>";
    const times = (html: string) => html.split(line).length - 1;
    expect(times(page(both))).toBe(1);
    expect(page(both)).toContain(own);
    expect(page(both, "plain")).toBe(`<p class="small" data-wait-copied="">${line}</p>`);
    expect(times(page(both, "folded"))).toBe(0);
    expect(page(both, "folded")).toContain(own);
    // One line, whatever it says, stays the note: nothing in plain view.
    for (const note of ["You chose this wait. Your signature turns it on.", line, "", null, undefined]) expect(page(note, "plain")).toBe("");
    // Only the first break counts, and only for the wait.
    expect(page(`${line}\nOne.\nTwo.`, "folded")).toContain("<p class=\"small\">One.\nTwo.</p>");
    expect(page("First.\nSecond.", "folded", "gas_top_up")).toContain("<p class=\"small\">First.\nSecond.</p>");
    expect(page("First.\nSecond.", "plain", "gas_top_up")).toBe("");
    // Something else than words can't be shown, so nothing is approved with it.
    expect(page(120, "plain")).toContain(UNREADABLE_HTML);
  });

  it("renders every row with its change tag, the notes and the plain lead", () => {
    const page = renderToStaticMarkup(<SettingsApproval value={review} chain={8453} />);
    expect(page).toContain("Settings you approve with this transaction");
    expect(page).toContain("a Safe smart wallet that you control");
    for (const row of review.owner_text!.sections[0].rows) expect(page).toContain(row.text.split(" 0x")[0]);
    expect(page).toContain(">New<");
    expect(page).toContain(">Changed<");
    expect(page).toContain(">Removed<");
    expect((page.match(/class="settings-tag"/g) ?? []).length).toBe(3);
    expect(page).toContain("It is not a total.");
    expect(page).toContain("Token transfers on Base: not changed by this approval.");
    expect(page).not.toContain(UNREADABLE_HTML);
  });
  it("fails closed when entries are present without readable words, and shows nothing when absent", () => {
    for (const broken of [{ ...review, owner_text: null }, { ...review, owner_text: { heading: "", lead: LEAD, sections: [] } }, { ...review, owner_text: { ...review.owner_text!, sections: [{ kind: "x", title: "t", rows: [{ text: "", status: "added" }] }] } }, { ...review, owner_text: { ...review.owner_text!, sections: [{ kind: "x", title: "t", rows: [{ text: "a", status: "weird" }] }] } }, "not an object", { owner_text: review.owner_text }]) {
      expect(settingsBlocked(broken)).toBe(true);
      expect(renderToStaticMarkup(<SettingsApproval value={broken} chain={8453} />)).toContain(UNREADABLE_HTML);
    }
    for (const absent of [null, undefined]) {
      expect(settingsBlocked(absent)).toBe(false);
      expect(renderToStaticMarkup(<SettingsApproval value={absent} chain={8453} />)).toBe("");
    }
    expect(readSettingsReview(review).blocked).toBe(false);
    // Entries with no section for their kind are unreadable too.
    for (const missing of [{ ...review, owner_text: { ...review.owner_text!, sections: [] } }, { ...review, owner_text: { ...review.owner_text!, sections: [review.owner_text!.sections[1]] } }]) {
      expect(settingsBlocked(missing)).toBe(true);
    }
    expect(settingsBlocked({ ...review, entries: [], owner_text: { ...review.owner_text!, sections: [] } })).toBe(false);
  });
  it("the setup review shows the settings beside its permissions", () => {
    const artifact = { identity: { safe: "base-safe", expected_safe: `0x${"9".repeat(40)}`, expected_chain_id: 8453, safe_tx_hash: `0x${"d".repeat(64)}` }, json: "{}",
      body: { reviewed_batch: { safe: "base-safe", expected_safe: `0x${"9".repeat(40)}`, expected_chain_id: 8453, safe_tx_hash: `0x${"d".repeat(64)}` }, tx_builder_json: {}, settings_review: review } };
    const page = renderToStaticMarkup(<SetupEffects artifact={artifact as never} exportMode={false} />);
    expect(page).toContain("Gas top-ups on Base");
    expect(page).toContain("You won&#x27;t be asked to confirm them separately.");
  });
  it("a permission update shows the settings and refuses to download hidden ones", () => {
    const covers = approvalReview(JSON.stringify({ approval_scope: [], safe_nonce: 4, settings_review: review, reviewed_batch: { expected_chain_id: 8453 } }))!;
    const page = renderToStaticMarkup(<ApprovalCovers review={covers} />);
    expect(page).toContain("Gas top-ups on Base");
    expect(page).toContain("transaction #4");
    const hidden = approvalReview(JSON.stringify({ approval_scope: [], settings_review: { ...review, owner_text: null } }))!;
    expect(settingsBlocked(hidden.settings)).toBe(true);
    expect(renderToStaticMarkup(<ApprovalCovers review={hidden} />)).toContain(UNREADABLE_HTML);
  });
  it("pending changes show the settings and disable sending and downloading when they can't be shown", () => {
    const hash = (d: string) => `0x${d.repeat(64)}`;
    const scope: CheckoutScope = { safe: "treasury", expected_safe: `0x${"1".repeat(40)}`, expected_chain_id: 8453, module: `0x${"2".repeat(40)}` };
    const draft: CheckoutDraft = { schema_version: 1, scope, revision: 7, digest: "a".repeat(64), items: [{ id: "root-1", intent: { kind: "permission_root", gas_top_up_revision: "gas:2", erc20_allowlist_revision: null, package_ids: ["curator/alpha"] } }] };
    const json = `{\n  "chainId": "8453",\n  "meta": {"createdFromSafeAddress": "${scope.expected_safe}"},\n  "transactions": [{"to":"${scope.module}","value":"0","data":"0xabcd"}]\n}\n`;
    const frozen: CheckoutReview = { id: "review-7", scope, draft_revision: 7, draft_digest: draft.digest, json, preimage: { nonce: "12", operation: 1, to: scope.module, data: "0xabcd" }, safe_tx_hash: hash("d"), calls: ["Set swap loss limit to 100 bps"], simulation: { verified: true }, root: null, module_postconditions: { swap_loss_bps: 100 } };
    const state = (r: CheckoutReview): CheckoutReviewState => ({ review: r, execution_status: "pending", postconditions_met: false, local_root_active: false, completion_confirmed: false } as CheckoutReviewState);
    const props = (r: CheckoutReview): PendingChangesPanelProps => ({ scope, draft, review: r, reviewReference: r.id, reviewState: state(r), recovery: "found",
      actions: { configurePermission: vi.fn(), refreshDraft: vi.fn(), remove: vi.fn(), prepare: vi.fn(), recover: vi.fn(), check: vi.fn(), download: vi.fn(), finalize: vi.fn(), edit: vi.fn(), backToEditing: vi.fn(), prepareAgain: vi.fn() } } as PendingChangesPanelProps);
    const shown = { ...frozen, settings_review: review };
    expect(pendingChangesModel(props(shown)).canDownload).toBe(true);
    const page = renderToStaticMarkup(<PendingChangesPanel {...props(shown)} />);
    expect(page).toContain("Gas top-ups on Base");
    expect(page).toMatch(/<button class="primary">Download batch<\/button>/);
    const hidden = renderToStaticMarkup(<PendingChangesPanel {...props({ ...frozen, settings_review: { ...review, owner_text: null } })} />);
    expect(hidden).toContain(UNREADABLE_HTML);
    expect(hidden).toMatch(/<button class="primary" disabled="">Download batch<\/button>/);
  });
  it("saved values complete the step; no settings editor calls a confirm tool", () => {
    const gas = { draft: { skipped: false }, confirmed_for_current_recipients: false } as unknown as GasStatus;
    expect(gasChoiceComplete(gas)).toBe(false);
    expect(gasChoiceComplete({ ...gas, approval: { state: "saved" } })).toBe(true);
    expect(gasChoiceComplete({ ...gas, approval: { state: "not_saved" } })).toBe(false);
    expect(gasChoiceComplete({ ...gas, approval: { state: "unknown" } })).toBe(false);
    const allow = { draft: { skipped: false }, confirmed: false } as unknown as AllowlistStatus;
    expect(allowlistChoiceComplete(allow)).toBe(false);
    expect(allowlistChoiceComplete({ ...allow, approval: { state: "in_waiting_batch" } })).toBe(true);
    expect(settingsSaved({ state: "skipped" })).toBe(false);
    // The reads say "saved"; the old chat confirmation no longer counts.
    expect(settingsSaved({ state: "confirmed_in_chat" } as never)).toBe(false);
    for (const file of ["wizard/GasTopUp.tsx", "wizard/Erc20Allowlist.tsx", "console/NativePerpMarkets.tsx"]) {
      const source = readFileSync(join(__dirname, "..", file), "utf8");
      expect(source).not.toMatch(/confirm_(gas_top_up_values|erc20_allowlist|perp_markets)/);
    }
  });
});
