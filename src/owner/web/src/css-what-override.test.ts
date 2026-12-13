// The pnpm override lifts css-what (reached only through rainbowkit ->
// @vanilla-extract/css, which asks for ^6) to the patched 8.1.0 line. This pins
// that the override is in effect and that vanilla-extract's selector check,
// the one place it calls css-what's parse, still works on it.
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const fromPage = createRequire(import.meta.url);
const fromRainbowkit = createRequire(fromPage.resolve('@rainbow-me/rainbowkit'));
const veDir = dirname(fromRainbowkit.resolve('@vanilla-extract/css/package.json'));
const fromVe = createRequire(join(veDir, 'package.json'));

describe('css-what override', () => {
  it('resolves css-what 8.1.0 or later for vanilla-extract', () => {
    const pkg = JSON.parse(readFileSync(fromVe.resolve('css-what/package.json'), 'utf8'));
    const [major, minor] = String(pkg.version).split('.').map(Number);
    expect(major > 8 || (major === 8 && minor >= 1)).toBe(true);
  });

  // vanilla-extract's validateSelector calls parse, turns a throw into "Invalid selector",
  // and walks the tokens for these types and the class attribute's name/value.
  it("keeps the parse contract vanilla-extract's selector check uses", async () => {
    const { parse } = await import(pathToFileURL(fromVe.resolve('css-what')).href);
    const [tokens] = parse('.target:hover > span');
    expect(tokens.map((t: { type: string }) => t.type)).toEqual(['attribute', 'pseudo', 'child', 'tag']);
    expect(tokens[0]).toMatchObject({ name: 'class', value: 'target' });
    expect(() => parse('.a{} .b')).toThrow();
    expect(() => parse('a[')).toThrow();
  });
});
