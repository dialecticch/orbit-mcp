/** An editor's backend sentence as one calm sentence and one action; the raw text is not shown. */
export function editorTrouble(raw: string, asset = "ETH", network = "this network"): { sentence: string; action?: "Reload settings" | "Edit" | "Try again" } {
  if (/belongs to a different (Safe|wallet)/i.test(raw)) return { sentence: "This draft belongs to another wallet.", action: "Reload settings" };
  if (/mismatch|draft changed|changed during|stale|revision/i.test(raw)) return { sentence: "These settings changed elsewhere. Reload them and try again.", action: "Reload settings" };
  if (/was skipped|no new top-up authority/i.test(raw)) return { sentence: "Top-ups are skipped for now. Edit to add wallets.", action: "Edit" };
  if (/At most 64/i.test(raw)) return { sentence: "You can list up to 64 wallets." };
  if (/nonzero and unique|listed once|unique/i.test(raw)) return { sentence: "Each wallet must be listed once." };
  if (/both operator and guardian/i.test(raw)) return { sentence: "Keep both your agent’s wallet and your protection wallet in the list." };
  if (/no code|balanceOf|not a token/i.test(raw)) return { sentence: `This isn’t a token on ${network}.` };
  if (/unit does not match/i.test(raw)) return { sentence: `Amounts are in ${asset} on ${network}.` };
  return { sentence: "Couldn’t save. Nothing was sent.", action: "Try again" };
}
