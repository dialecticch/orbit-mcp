import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { StopKeystore } from "./StopKeystore";
import { SetAsideDone, SET_ASIDE_ROUTE } from "./SetAsideWallets";
import { consoleCall } from "../api";
vi.mock("../api", () => ({ consoleCall: vi.fn(), TOKEN: "test-token" }));

let view: ReactTestRenderer | undefined;
const fetchMock = vi.fn();
beforeEach(() => { vi.stubGlobal("fetch", fetchMock); });
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; vi.resetAllMocks(); vi.unstubAllGlobals(); });
const flush = () => act(async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); });
const text = () => JSON.stringify(view!.toJSON());
const labels = () => view!.root.findAllByType("button").map(b => b.children.join(""));
const reply = (status: number, body: unknown) => ({ ok: status < 300, status, json: async () => body });

const OFFER = "The wallets saved on this computer were never used, so you can set them aside and start fresh with a new agent wallet. Nothing is deleted: the old files are kept and can be moved back.";
const UNCONFIRMED = "Orbit couldn’t confirm the wallets saved on this computer were never used, so it won’t set them aside. Check your connection and try again, or restore the password file from your backup.";
const USED = "A wallet saved on this computer has been used, so it can’t be set aside here. Restore its password file from your backup, or ask your agent for help.";
const DONE = "The old files are kept in a dated “set-aside” folder inside Orbit’s folder on the computer Orbit runs on, and can be moved back. Next, create your agent’s new wallet.";

async function locked(onSetAside = vi.fn()) {
  await act(async () => { view = create(<StopKeystore existingKey locked onSetAside={onSetAside} onCreated={vi.fn()} />); });
  await flush();
  return onSetAside;
}
const press = async (props: object) => { await act(async () => view!.root.findByProps(props).props.onClick()); await flush(); };

// The offer appears only when the server says every old wallet was never used, and the click goes to the
// owner-only route, which decides.
it("offers set aside only when the server confirms, and the click uses the owner route", async () => {
  vi.mocked(consoleCall).mockResolvedValueOnce({ offer: true, verdict: "never_used", message: OFFER });
  fetchMock.mockResolvedValueOnce(reply(200, { set_aside: true, message: DONE }));
  const onSetAside = await locked();
  expect(consoleCall).toHaveBeenCalledExactlyOnceWith("check_unused_wallets", {});
  expect(text()).toContain(OFFER);
  expect(labels()).toEqual(["Check again", "Set aside and start fresh"]);
  await press({ "data-action": "set-aside-wallets" });
  expect(fetchMock).toHaveBeenCalledOnce();
  const [url, init] = fetchMock.mock.calls[0];
  expect(url).toBe(SET_ASIDE_ROUTE);
  expect(init.method).toBe("POST");
  expect(init.headers.Authorization).toBe("Bearer test-token");
  // Never a console action or a tool.
  expect(consoleCall).not.toHaveBeenCalledWith("set_aside_unused_wallets", expect.anything());
  expect(onSetAside).toHaveBeenCalledExactlyOnceWith(DONE);
});

it.each([
  ["a read failed", { offer: false, verdict: "unconfirmed", message: UNCONFIRMED }, UNCONFIRMED],
  ["a wallet was used", { offer: false, verdict: "used", message: USED }, USED],
])("no button when %s, and says so plainly", async (_, answer, words) => {
  vi.mocked(consoleCall).mockResolvedValueOnce(answer);
  await locked();
  expect(text()).toContain(words);
  expect(labels()).toEqual(["Check again"]);
});

it("no button when the check itself can't be reached", async () => {
  vi.mocked(consoleCall).mockRejectedValueOnce(new Error("Failed to fetch"));
  await locked();
  expect(text()).toContain("couldn’t confirm the wallets saved on this computer were never used");
  expect(text()).not.toContain("Failed to fetch");
  expect(labels()).toEqual(["Check again"]);
});

it("Check again re-reads the wallets: unconfirmed, then offered", async () => {
  vi.mocked(consoleCall).mockImplementation(async (tool: string) => {
    if (tool === "refresh_state") return { config: "unchanged" };
    const reads = vi.mocked(consoleCall).mock.calls.filter(([t]) => t === "check_unused_wallets").length;
    return reads === 1 ? { offer: false, verdict: "unconfirmed", message: UNCONFIRMED } : { offer: true, verdict: "never_used", message: OFFER };
  });
  await locked();
  expect(text()).toContain(UNCONFIRMED);
  await act(async () => view!.root.findAllByType("button")[0].props.onClick());
  await flush();
  expect(vi.mocked(consoleCall).mock.calls.filter(([t]) => t === "check_unused_wallets")).toHaveLength(2);
  expect(text()).toContain(OFFER);
  expect(text()).not.toContain(UNCONFIRMED);
  expect(labels()).toEqual(["Check again", "Set aside and start fresh"]);
});

it("shows the server's refusal when the click finds a wallet was used, and Check again clears it", async () => {
  vi.mocked(consoleCall).mockImplementation(async (tool: string) =>
    tool === "refresh_state" ? { config: "unchanged" } : { offer: true, verdict: "never_used", message: OFFER });
  fetchMock.mockResolvedValueOnce(reply(409, { error: USED, data: { code: "wallets_used" } }));
  const onSetAside = await locked();
  await press({ "data-action": "set-aside-wallets" });
  expect(onSetAside).not.toHaveBeenCalled();
  expect(text()).toContain(USED);
  expect(labels()).toEqual(["Check again"]);
  await act(async () => view!.root.findAllByType("button")[0].props.onClick());
  await flush();
  expect(text()).not.toContain(USED);
  expect(labels()).toEqual(["Check again", "Set aside and start fresh"]);
});

it("a failed request is said without technical detail", async () => {
  vi.mocked(consoleCall).mockResolvedValueOnce({ offer: true, verdict: "never_used", message: OFFER });
  fetchMock.mockRejectedValueOnce(new TypeError("NetworkError when attempting to fetch resource."));
  await locked();
  await press({ "data-action": "set-aside-wallets" });
  expect(text()).toContain("Orbit couldn’t confirm the wallets were set aside");
  expect(text()).not.toContain("NetworkError");
});

it("after setting aside, says where the files are kept in plain words and continues", async () => {
  const onContinue = vi.fn();
  await act(async () => { view = create(<SetAsideDone message={DONE} onContinue={onContinue} />); });
  expect(text()).toContain("“set-aside” folder inside Orbit’s folder");
  expect(text()).toContain("can be moved back");
  expect(text()).not.toMatch(/\/[a-z]/);
  for (const word of ["co-owner", "keystore", "nonce"]) expect(text().toLowerCase()).not.toContain(word);
  await act(async () => view!.root.findByType("button").props.onClick());
  expect(onContinue).toHaveBeenCalledOnce();
});
