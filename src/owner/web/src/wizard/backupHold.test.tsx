import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { RecoveryBackup, backupScreenHeld } from "./RecoveryBackup";
// Once shown, the backup screen waits for Download or an explicit "I'll do it later" (offered only when Orbit says the
// backup doesn't hold setup up); it never moves on by itself.
const holds = { required: true, saved_by_user: false };
const later = { required: true, saved_by_user: false, blocks_setup: false };
it("stays once shown, until saved or put off by the owner", () => {
  expect(backupScreenHeld(false, holds, false)).toBe(true);
  expect(backupScreenHeld(true, later, false)).toBe(true);
  expect(backupScreenHeld(true, later, true)).toBe(false);
  expect(backupScreenHeld(true, { ...later, saved_by_user: true }, false)).toBe(false);
  expect(backupScreenHeld(false, later, false)).toBe(false);
});
it("offers I'll do it later only when given a way to", () => {
  expect(renderToStaticMarkup(<RecoveryBackup onSaved={() => {}} onLater={() => {}}/>)).toContain("I’ll do it later");
  expect(renderToStaticMarkup(<RecoveryBackup onSaved={() => {}}/>)).not.toContain("I’ll do it later");
});
// The tab remembers the backup screen was shown (a flag only), so a reload brings it back until the backup is saved or put
// off, and the flag lives across tabs; the copy-part buttons sit under "Other ways to save".
it("remembers across tabs that the backup screen was shown", async () => {
  const { rememberBackupShown, backupShownBefore } = await import("./RecoveryBackup");
  const m = new Map<string, string>();
  const { vi } = await import("vitest");
  vi.stubGlobal("sessionStorage", { getItem: () => null, setItem: () => {}, removeItem: () => {} });
  vi.stubGlobal("localStorage", { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) });
  expect(backupShownBefore("base")).toBe(false);
  rememberBackupShown("base");
  expect(backupShownBefore("base")).toBe(true);
  vi.unstubAllGlobals();
  expect(renderToStaticMarkup(<RecoveryBackup onSaved={() => {}}/>)).toContain("Other ways to save");
});

// The agent's wallet holds only gas for network fees, never the owner's money; the backup says so.
it("says the backup recovers the agent's wallet and the gas money on it", () => {
  const html = renderToStaticMarkup(<RecoveryBackup onSaved={() => {}}/>);
  expect(html).toContain("It’s the only way to recover your agent’s wallet and the gas money on it.");
  expect(html).not.toContain("funds held on it");
});
