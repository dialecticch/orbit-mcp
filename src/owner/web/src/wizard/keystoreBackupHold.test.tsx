import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { afterEach, expect, it, vi } from "vitest";
import { consoleCall } from "../api";
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn() }));
const { StopKeystore, keystoreBackupPending, clearKeystoreBackup } = await import("./StopKeystore");
// The just-created backup is held (in memory; public metadata only) until the user saves it, across the unmount of
// StopKeystore when Orbit reports the new wallet.
let view: ReactTestRenderer | undefined;
afterEach(async () => { await act(async () => view?.unmount()); view = undefined; clearKeystoreBackup(); vi.resetAllMocks(); });
it("keeps the backup screen through an unmount until it is saved", async () => {
  vi.mocked(consoleCall).mockImplementation((async (name: string) => name === "create_operator_keystore" ? { role: "operator", address: "0x" + "2".repeat(40), keystore: "k", signer_wired: true, next: "" } : {}) as never);
  await act(async () => { view = create(<StopKeystore onCreated={vi.fn()}/>); });
  await act(async () => { await view!.root.findByProps({ "data-action": "create-operator-keystore" }).props.onClick(); });
  expect(keystoreBackupPending()).toBe(true);
  await act(async () => view!.unmount());
  await act(async () => { view = create(<StopKeystore onCreated={vi.fn()}/>); });
  expect(JSON.stringify(view!.toJSON())).toContain("Save its backup.");
});
it("offers I'll do it later when the backup doesn't hold setup up", async () => {
  vi.mocked(consoleCall).mockImplementation((async (name: string) => name === "create_operator_keystore" ? { role: "operator", address: "0x" + "2".repeat(40), keystore: "k", signer_wired: true, next: "" } : {}) as never);
  await act(async () => { view = create(<StopKeystore onCreated={vi.fn()} backupCanWait/>); });
  await act(async () => { await view!.root.findByProps({ "data-action": "create-operator-keystore" }).props.onClick(); });
  expect(JSON.stringify(view!.toJSON())).toContain("I’ll do it later");
});
