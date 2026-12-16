import {readdirSync, readFileSync, statSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {expect, it} from 'vitest';

// The bundled page fonts have no U+2212 (minus sign), so the browser draws a
// missing-glyph box wherever it appears. Negative amounts use the ASCII "-".
const root = fileURLToPath(new URL('.', import.meta.url));
const sources = (dir: string): string[] => readdirSync(dir).flatMap(name => {
  const path = join(dir, name);
  if (statSync(path).isDirectory()) return sources(path);
  return /\.(ts|tsx|css)$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
});

it('page source has no minus-sign glyph the fonts cannot draw', () => {
  const found = sources(root).filter(path => readFileSync(path, 'utf8').includes('−')).map(path => path.slice(root.length));
  expect(found).toEqual([]);
});
