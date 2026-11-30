import { act, create } from "react-test-renderer";
import { expect, it, vi } from "vitest";
import { ProtectionRows } from "./SettingsPage";
import { protectionOpensSetup } from "./setupDone";
// When the guardian has run out, "Open protection" goes to the wallet whose protection step is open (the top-up with its
// amounts), and Settings shows it off, with the same way there.
const scope = { safe: "base-safe", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
const p = { machine: "base-safe", chain: "base", safe_address: scope.address, execution_confirmed: true, local_root_active: true };
const drained = { safe: "base-safe", batch_prerequisites: p, protection: { ready: false, status: "needs_funding", chain: "base" } } as never;
const on = { safe: "base-safe", batch_prerequisites: p, protection: { ready: true, chain: "base" } } as never;
it("opens the protection step when the wallet's protection is off", () => {
  expect(protectionOpensSetup([drained], [scope], scope)).toBe(true);
  expect(protectionOpensSetup([on], [scope], scope)).toBe(false);
  expect(protectionOpensSetup(null, [scope], scope)).toBe(false);
});
it("Settings shows a wallet whose protection step is open as off, with Turn on leading to that step", async () => {
  const onOpen = vi.fn(), onTurnOn = vi.fn();
  let view!: ReturnType<typeof create>;
  await act(async () => { view = create(<ProtectionRows scopes={[scope]} states={{ "base-safe": "unverified" }} setupOff={["base-safe"]} onOpen={onOpen} onTurnOn={onTurnOn}/>); });
  const text = JSON.stringify(view.toJSON());
  expect(text).toContain("Off");
  expect(text).not.toContain("Couldn’t check");
  const b = view.root.findAllByType("button").find(x => [x.props.children].flat().join("") === "Turn on")!;
  await act(async () => { b.props.onClick(); });
  expect(onTurnOn).toHaveBeenCalledWith(scope);
  expect(onOpen).not.toHaveBeenCalled();
});
