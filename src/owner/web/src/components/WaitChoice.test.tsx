import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { WaitChoice, WAIT_ROUTE, WAIT_OPTIONS, asksForWait, waitMeaning } from "./WaitChoice";
import { PendingChangesPanel, type CheckoutDraft, type CheckoutScope, type PendingChangesActions } from "../console/PendingChangesPanel";
vi.mock("../api", () => ({ consoleCall: vi.fn(), TOKEN: "test-token" }));

let view: ReactTestRenderer | undefined;
const fetchMock = vi.fn();
beforeEach(() => { vi.stubGlobal("fetch", fetchMock); });
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; vi.resetAllMocks(); vi.unstubAllGlobals(); });
const flush = () => act(async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); });
const reply = (status: number, body: unknown) => ({ ok: status < 300, status, json: async () => body });
const useButton = () => view!.root.findAllByType("button").find(b => b.children.join("").includes("Use this wait"))!;

// Four choices, none preselected; the owner route
// records the one chosen, and setup prepares again with it.
it("offers the choices with none selected, and saves only the owner's pick", async () => {
  const onSaved = vi.fn();
  await act(async () => { view = create(<WaitChoice chainId={8453} onSaved={onSaved} />); });
  const radios = view!.root.findAllByType("input");
  expect(radios.map(r => Number(r.props.value))).toEqual([...WAIT_OPTIONS]);
  expect(radios.every(r => r.props.checked === false)).toBe(true);
  expect(useButton().props.disabled).toBe(true);
  await act(async () => radios[1].props.onChange());
  expect(JSON.stringify(view!.toJSON())).toContain(waitMeaning(120));
  fetchMock.mockResolvedValueOnce(reply(200, { saved: true, seconds: 120 }));
  await act(async () => useButton().props.onClick());
  await flush();
  const [url, init] = fetchMock.mock.calls[0];
  expect(url).toBe(WAIT_ROUTE);
  expect(init.headers.Authorization).toBe("Bearer test-token");
  expect(JSON.parse(init.body)).toEqual({ chain_id: 8453, seconds: 120 });
  expect(onSaved).toHaveBeenCalledOnce();
});

it("keeps the step open with the server's words when saving fails", async () => {
  const onSaved = vi.fn();
  await act(async () => { view = create(<WaitChoice chainId={1} onSaved={onSaved} />); });
  await act(async () => view!.root.findAllByType("input")[0].props.onChange());
  fetchMock.mockResolvedValueOnce(reply(400, { error: "Choose a wait of 30 seconds, 2 minutes, 10 minutes or 30 minutes." }));
  await act(async () => useButton().props.onClick());
  await flush();
  expect(onSaved).not.toHaveBeenCalled();
  expect(JSON.stringify(view!.toJSON())).toContain("Choose a wait of 30 seconds, 2 minutes, 10 minutes or 30 minutes.");
});

it("recognises the stop by its code, never by its words", () => {
  expect(asksForWait({ data: { code: "module_cooldown_choice_needed" } })).toBe(true);
  expect(asksForWait(new Error("How long should your agent wait"))).toBe(false);
  expect(waitMeaning(30)).toBe("At most one swap every 30 seconds, and the same action on the same position at most once every 30 seconds. Steps inside one action aren't slowed.");
  expect(waitMeaning(1800)).toBe("At most one swap every 30 minutes, and the same action on the same position at most once every 30 minutes. Steps inside one action aren't slowed.");
  expect([...WAIT_OPTIONS]).toEqual([30, 120, 600, 1800]);
});

it("a permissions update that needs the choice asks it in Pending changes", () => {
  const scope: CheckoutScope = { safe: "treasury", expected_safe: `0x${"1".repeat(40)}`, expected_chain_id: 8453, module: `0x${"2".repeat(40)}` };
  const draft: CheckoutDraft = { schema_version: 1, scope, revision: 7, digest: "a".repeat(64), items: [
    { id: "root-1", intent: { kind: "permission_root", gas_top_up_revision: null, erc20_allowlist_revision: null, package_ids: ["curator/alpha"] } },
  ] };
  const actions = { configurePermission: vi.fn(), refreshDraft: vi.fn(), remove: vi.fn(), prepare: vi.fn(), recover: vi.fn(), check: vi.fn(), download: vi.fn(), finalize: vi.fn(), edit: vi.fn(), backToEditing: vi.fn(), prepareAgain: vi.fn() } as PendingChangesActions;
  const page = renderToStaticMarkup(<PendingChangesPanel scope={scope} draft={draft} review={null} reviewReference={null} reviewState={null} recovery="empty" actions={actions} prepareRefusal={{ code: "module_cooldown_choice_needed", detail: "How long…" }} />);
  expect(page).toContain("One choice before you approve.");
  expect(page).toContain("How long should your agent wait between actions of the same kind?");
  expect(page).toContain('data-stop="wait-choice"');
  expect(page).not.toContain("checked");
});
