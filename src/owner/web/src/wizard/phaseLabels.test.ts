import {readdirSync, readFileSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {describe, expect, it} from 'vitest';

/** A phase label names a phase; it does not count ("Prepare · 4 of 5" would promise a five-step flow that optional screens contradict). */
const SRC = fileURLToPath(new URL('..', import.meta.url));

function sources(dir: string): string[] {
  return readdirSync(dir, {withFileTypes: true}).flatMap(entry => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sources(path);
    return entry.isFile() && path.endsWith('.tsx') && !path.includes('.test.') ? [path] : [];
  });
}

describe('wizard phase labels', () => {
  const labels = sources(SRC).flatMap(path =>
    [...readFileSync(path, 'utf8').matchAll(/phase="([^"]*)"/g)].map(m => m[1]),
  );

  it('there are labels to check', () => {
    // Non-vacuity: every assertion below passes over an empty list.
    expect(labels.length).toBeGreaterThan(5);
  });

  it('no label counts the steps', () => {
    const counting = labels.filter(l => /\d+\s*of\s*\d+/i.test(l) || /\bstep\s*\d/i.test(l));
    expect(counting, 'a phase label is back to counting steps').toEqual([]);
    for(const name of ['wizard/Stepper.tsx','wizard/GatherForm.tsx','wizard/InitialNetworkChoice.tsx']) {
      expect(readFileSync(join(SRC,name),'utf8').replace(/\/\/[^\n]*/g,'')).not.toMatch(/\d+\s*of\s*\d+/i);
    }
    expect(labels.every(label=>!label.includes('·'))).toBe(true);
  });
});
