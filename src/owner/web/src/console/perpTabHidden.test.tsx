import {describe,expect,it} from 'vitest';
import {groupsForArea,networksHavePerps} from './sidebarModel';
import type {SafeScope} from './ownerNavigation';

// Perp markets are Hyperliquid's, on HyperEVM. A setup whose networks have no perps (Base only) shows no Perp markets item; the Rules page's topic is covered in rulesPages.test.tsx.
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const hyper:SafeScope={safe:'hyper-safe',chain:'hyperevm',chainId:999,address:'0x'+'2'.repeat(40)};
const items=(perps:boolean)=>groupsForArea('rules',{perps}).flatMap(g=>g.items.map(i=>i.id));
describe('Perp markets on a setup without perps',()=>{
 it('only networks with Hyperliquid have perps',()=>{
  expect(networksHavePerps([base])).toBe(false);
  expect(networksHavePerps([base,hyper])).toBe(true);
  expect(networksHavePerps([])).toBe(false);
 });
 it('the Permissions items leave out Perp markets on a Base-only setup',()=>{
  expect(items(false)).not.toContain('perp-markets');
  expect(items(false)).toContain('token-transfers');
  expect(items(true)).toContain('perp-markets');
  // Without the option, every item shows as before.
  expect(groupsForArea('rules').flatMap(g=>g.items.map(i=>i.id))).toContain('perp-markets');
 });
});
