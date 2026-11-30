import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";
// On a very wide screen the limits row's long explanation must not take the whole width and shrink the label column to one
// letter per line. The rows table keeps its columns and wraps words.
it("keeps the label column of a settings table readable at any width", () => {
  const css = readFileSync(fileURLToPath(new URL("./styles.css", import.meta.url)), "utf8");
  expect(css).toMatch(/table\.rows \{[^}]*table-layout: fixed/);
  expect(css).toMatch(/table\.rows td\.k \{[^}]*overflow-wrap: break-word/);
  expect(css).toMatch(/table\.rows td\.v \{[^}]*overflow-wrap: anywhere/);
});
