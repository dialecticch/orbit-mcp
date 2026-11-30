// Owner-facing copy speaks to the owner as "you", and the Safe is "a Safe smart wallet that you control". It never implies
// co-owners. This guard reads every non-test source file and fails on the phrases that do.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = join(__dirname);
const FORBIDDEN: RegExp[] = [
  /\b(your|its|the|safe|selected|current|other) owners\b/i,
  /\bowners['’] (approval|change|transaction)/i,
  /\bowners (approve|approved|sign|review|control|still|need|must|can|already|have|ran|execute|do)\b/i,
  /\b(another|each|other) owner\b/i,
  /\bco-?owners?\b/i,
  /\bwaiting for owners\b/i,
  /\bwho owns your safe\b/i,
  // "N of M must approve" reads as other people (UI re-run): approvals are
  // the wallets you control.
  /\bmust approve\b/i,
];

function sources(dir: string, out: string[] = []): string[] {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) {
      if (name !== "node_modules") sources(p, out);
    } else if (/\.(ts|tsx)$/.test(name) && !/\.test\.tsx?$/.test(name)) {
      out.push(p);
    }
  }
  return out;
}

describe("owner-facing copy never implies co-owners", () => {
  it("no source file carries a co-owner phrase", () => {
    const hits: string[] = [];
    for (const file of sources(ROOT)) {
      const lines = readFileSync(file, "utf8").split("\n");
      lines.forEach((line, i) => {
        // Comments explain code, not the page.
        const code = line.replace(/^\s*(\/\/|\*|\/\*).*$/, "");
        for (const re of FORBIDDEN) {
          if (re.test(code)) hits.push(`${file.slice(ROOT.length + 1)}:${i + 1}: ${line.trim()}`);
        }
      });
    }
    expect(hits).toEqual([]);
  });
});
