import { act, create } from "react-test-renderer";
import { expect, it, vi } from "vitest";
import { YourSafes } from "./SettingsPage";
import { openSetupStep } from "./setupDone";
// Each wallet names the step that is actually open, with the way to it: an unfinished wallet does not look finished, and a
// finished one (backup unsaved) does not read "Setup not finished".
const safes = [{ name: "base-safe", chain: "base", safe: "0x" + "1".repeat(40) }, { name: "eth-safe", chain: "mainnet", safe: "0x" + "1".repeat(40) }] as never;
it("names the open step and offers its action", async () => {
  const onContinue = vi.fn(), onOpenStep = vi.fn();
  let view!: ReturnType<typeof create>;
  await act(async () => { view = create(<YourSafes safes={safes} open={[{ safe: "eth-safe", step: "setup" }, { safe: "base-safe", step: "backup" }]} onContinue={onContinue} onOpenStep={onOpenStep}/>); });
  const text = JSON.stringify(view.toJSON());
  expect(text).toContain("Setup not finished");
  expect(text).toContain("Backup not saved");
  const click = async (label: string) => { const b = view.root.findAllByType("button").find(x => [x.props.children].flat().join("") === label)!; await act(async () => { b.props.onClick(); }); };
  await click("Continue setting up");
  expect(onContinue).toHaveBeenCalledWith("eth-safe");
  await click("Save backup");
  expect(onOpenStep).toHaveBeenCalledWith("base-safe", "backup");
});
it("finds the step that is open, setup before protection before the backup", () => {
  const scope = { safe: "s", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) };
  const p = { machine: "s", chain: "base", safe_address: scope.address, execution_confirmed: true, local_root_active: true };
  const done = { safe: "s", batch_prerequisites: p, protection: { ready: true, chain: "base" }, recovery_backup: { required: true, saved_by_user: true } } as never;
  expect(openSetupStep(done, scope)).toBeNull();
  expect(openSetupStep({ ...(done as object), recovery_backup: { required: true, saved_by_user: false } } as never, scope)).toBe("backup");
  expect(openSetupStep({ ...(done as object), protection: { ready: false, status: "needs_funding", chain: "base" } } as never, scope)).toBe("protection");
  expect(openSetupStep({ ...(done as object), batch_prerequisites: { ...p, execution_confirmed: false, local_root_active: false } } as never, scope)).toBe("setup");
});
