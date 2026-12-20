import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// Owners, Safes, recipients and tokens are never shown as plain <code>/mono
// hex: every owner-visible address goes through the shared Address component
// (or SafeText, which uses it for anything that is an address). The only
// exception is a "Technical details" disclosure.
const root = fileURLToPath(new URL(".", import.meta.url));
function sources(dir: string): string[] {
  return readdirSync(dir).flatMap(name => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return sources(path);
    return /\.tsx$/.test(name) && !/\.test\.tsx$/.test(name) && name !== "preview.tsx" && name !== "Address.tsx" ? [path] : [];
  });
}
const ADDRESSY = /(safe|address|recipient|token|forwarder|spender|owner|signer|wallet|module|operator|guardian)(?![a-z_]*(hash|url|name|label|count|symbol))/i;
export function rawAddressRenders(src: string): string[] {
  return src.split("\n").flatMap(line => {
    if (/Technical details/.test(line)) return [];
    const hits = line.match(/<(code|span|dd|p|strong|div)\b[^>]*>\{[^{}]*\}<\/\1>/g) ?? [];
    // Only what the expression RENDERS counts: prose in string literals is
    // copy, a condition is not output, and a call (a label or a name
    // helper) is not a raw value.
    const rendered = (h: string) => {
      const e = h.replace(/<[^>]*>/g, "").replace(/^\{|\}$/g, "").replace(/'[^']*'|"[^"]*"|`[^`]*`/g, "\"\"");
      const q = e.indexOf("?");
      return (q < 0 ? [e] : e.slice(q + 1).split(":")).map(part => part.trim());
    };
    // An address inside running text. `.safe` on a scope is the configured
    // NAME in this codebase (its address is `.address`/`expected_safe`), and
    // an <option> can only hold text; code between `=>`/backticks is not JSX.
    const inText = (line.match(/>[^<>]*\{[A-Za-z_$][\w$.?]*\}[^<>]*</g) ?? [])
      .filter(t => !/=>|`|\(/.test(t.split("{")[0]))
      .filter(t => !new RegExp(`<option[^>]*${t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`).test(line))
      .filter(t => (t.match(/\{([A-Za-z_$][\w$.?]*)\}/g) ?? []).some(e =>
        ADDRESSY.test(e) && !/hash|name|label|decimals|amount|count/i.test(e) && !/(^\{|\.)safe\}$/.test(e)));
    return [...hits.filter(h => !/tx_hash|safe_tx|\.hash\b/.test(h)
      && rendered(h).some(part => !part.includes("(") && ADDRESSY.test(part))), ...inText.filter(t => !hits.some(h => h.includes(t.slice(1, -1))))];
  });
}

// Spots the name pattern flags that render no address, each with its reason. Exact file and render.
const NOT_ADDRESSES: Record<string, string> = {
  // #367: the server's own sentence for a waiting update. Orbit composes it from the reviewed batch and only ever
  // sends one of its fixed sentences, none with an address (allowlisted on save and on read, server side).
  "console/PendingRootUpdate.tsx: <p data-update-sentence>{update.owner_sentence}</p>": "fixed server sentence, no address",
};

describe("addresses render through the Address component", () => {
  it("renders no raw address anywhere on the owner page", () => {
    const offenders = sources(root).flatMap(file => rawAddressRenders(readFileSync(file, "utf8")).map(h => `${file.slice(root.length)}: ${h}`))
      .filter(o => !(o in NOT_ADDRESSES));
    expect(offenders).toEqual([]);
  });
  it("keeps every exemption in use", () => {
    const all = sources(root).flatMap(file => rawAddressRenders(readFileSync(file, "utf8")).map(h => `${file.slice(root.length)}: ${h}`));
    for (const spot of Object.keys(NOT_ADDRESSES)) expect(all).toContain(spot);
  });
  it("catches the shapes the bench found", () => {
    expect(rawAddressRenders(`<code>{current.safe}</code>`)).toHaveLength(1);
    expect(rawAddressRenders(`<span className="wz-mono">{p.recipient}</span>`)).toHaveLength(1);
    expect(rawAddressRenders(`<code>{status.batch.safe_tx_hash}</code>`)).toHaveLength(0);
    // An address inside running text.
    expect(rawAddressRenders(`{isOwner === true && <>Connected {address} · Safe owner ✓</>}`)).toHaveLength(1);
  });
  it("renders the review's owners through Address", () => {
    const gather = readFileSync(join(root, "wizard/GatherForm.tsx"), "utf8");
    expect(gather).not.toMatch(/<code className="detail-value" key=\{s\}>\{s\}<\/code>/);
  });
});
