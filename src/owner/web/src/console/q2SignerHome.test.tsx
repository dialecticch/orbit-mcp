// Assumes Q2 = yes (the owner has not answered): Orbit's Hyperliquid signer lives only in Settings → Hyperliquid,
// and every other place that names it opens that one row.
import { describe, expect, it } from 'vitest';
import { groupsForArea, areaOfItem } from './sidebarModel';
import { settingsGroupOf, type SettingsItem } from './ownerNavigation';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const items=(perps:boolean)=>groupsForArea('settings',{perps}).flatMap(g=>g.items.map(i=>i.id));
const src=(f:string)=>readFileSync(join(__dirname,f),'utf8');

describe('Q2: one home for the Hyperliquid signer',()=>{
 it('Settings → Hyperliquid is a Settings item, shown only when a network has perps',()=>{
  expect(areaOfItem('hyperliquid')).toBe('settings');
  expect(settingsGroupOf('hyperliquid' as SettingsItem)).toBe('safe');
  expect(items(true)).toContain('hyperliquid');
  expect(items(false)).not.toContain('hyperliquid');
 });
 it('the item opens the signer row',()=>{
  expect(src('SettingsPage.tsx')).toMatch(/case 'hyperliquid':\{const hl=scope\?\.chainId===999\?scope:firstHl;return hl\?`hl-signer:\$\{hl\.safe\}`:null;\}/);
 });
 it('the stopped-key notice, the Packages row and the Perp markets panel all open Settings → Hyperliquid',()=>{
  const consoleSrc=src('Console.tsx');
  expect(consoleSrc).toMatch(/hyperliquid:'hyperliquid'\}/);
  expect(consoleSrc).toMatch(/<PerpPermissionsPanel[^>]*onSigner=\{\(\)=>navigate\(settingsRoute\('hyperliquid',scope\)\)\}/);
  expect(src('PackagesPage.tsx')).toMatch(/onHyperliquid=\{at=>navigate\(settingsRoute\('hyperliquid',at\)\)\}/);
  expect(consoleSrc+src('PackagesPage.tsx')).not.toMatch(/settingsRoute\('perp-markets'/);
 });
 it('the Perp markets panel no longer renders the signer controls',()=>{
  expect(src('PerpPermissionsPanel.tsx')).not.toMatch(/<HyperliquidSigner/);
 });
});
