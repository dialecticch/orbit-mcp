// The owner page names a Safe the one way the console tools take it (flat `safe`, optional checks). Older shapes are refused by
// Orbit (`identity_shape_removed`), so a page call in one would fail.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = join(__dirname);

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === "fixtures" ? [] : sources(path);
    return /\.(ts|tsx)$/.test(name) && !/\.test\./.test(name) && !/preview/.test(name) ? [path] : [];
  });
}

/** The balanced `{...}` that starts at `from`. */
function braced(text: string, from: number): string | null {
  let depth = 0;
  for (let i = from; i < text.length; i++) {
    if (text[i] === "{") depth++;
    else if (text[i] === "}" && --depth === 0) return text.slice(from, i + 1);
  }
  return null;
}

/** An older identity key in the literal arguments of a console tool call. */
const OLDER = /(?:[{,]\s*)(identity|scope|setup_scope|destination_chain|destination_safe|expected_destination_safe|source|destination)\s*[:,}]/;

export function olderShapes(text: string, label = "sample"): string[] {
  const found: string[] = [];
  const call = /\b(?:consoleCall|consoleCallRaw|tool)\s*(?:<[^>]*>)?\(\s*['"]([a-z_]+)['"]\s*,\s*\{/g;
  for (const m of text.matchAll(call)) {
    const args = braced(text, m.index! + m[0].length - 1);
    const hit = args && OLDER.exec(args);
    if (hit) found.push(`${label}: ${m[1]} passes \`${hit[1]}\``);
  }
  return found;
}

describe("the one Safe identity shape on the owner page", () => {
  it("the scanner flags an older shape and passes the canonical one", () => {
    expect(olderShapes("consoleCall('acquire_credential',{identity,revision:r})")).toHaveLength(1);
    expect(olderShapes("tool('run_quick_setup',{chain:c,setup_scope:s})")).toHaveLength(1);
    expect(olderShapes("consoleCall<X>('get_checkout_review',{scope,id})")).toHaveLength(1);
    expect(olderShapes("tool('get_setup_bridge_eligibility',{source:a,destination:b})")).toHaveLength(1);
    expect(olderShapes("consoleCall('acquire_credential',{...identity,revision:r})")).toEqual([]);
    expect(olderShapes("consoleCall('set_aside_add_chain',{source_safe:s,chain:c})")).toEqual([]);
  });

  it("no console call on the page passes an older identity shape", () => {
    const found = sources(ROOT).flatMap((path) => olderShapes(readFileSync(path, "utf8"), path.slice(ROOT.length + 1)));
    expect(found).toEqual([]);
  });
});
