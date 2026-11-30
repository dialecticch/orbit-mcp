import {describe,expect,it,vi} from 'vitest';
import fs from 'node:fs';
import {act,create} from 'react-test-renderer';
import {anchorSetupHistory} from '../App';
import {MandateLimits} from './MandateLimits';
const src=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');

// Reopening the owner link at Approve or Sign-limits does not send the user through Gas top-ups and token recipients again:
// once the setup batch carries the saved settings, Orbit's own confirmed draft counts as reviewed.
describe('reopening at Approve keeps the saved settings',()=>{
 it('the gas and token gates accept Orbit’s confirmed draft once the batch carries it',()=>{
  const w=src('./Wizard.tsx');
  expect(w).toContain('const settingsInBatch=');
  expect(w).toMatch(/if\(settingsInBatch&&gasStatus&&gasStatus\.chain===chain&&gasChoiceComplete\(gasStatus\)&&reviewedGas\?\.draft\.revision!==gasStatus\.draft\.revision\)setReviewedGas\(gasStatus\)/);
  expect(w).toMatch(/if\(settingsInBatch&&allowlistStatus&&allowlistStatus\.chain===chain&&allowlistChoiceComplete\(allowlistStatus\)&&reviewedAllowlist\?\.draft\.revision!==allowlistStatus\.draft\.revision\)setReviewedAllowlist\(allowlistStatus\)/);
 });
});

// Browser Back from the first setup screen does not leave the app on a blank page.
describe('Back stays in the page',()=>{
 it('the first entry is anchored once, so Back lands on the same page',()=>{
  const calls:string[]=[];
  const h={state:null as unknown,replaceState:vi.fn((s:unknown)=>{h.state=s;calls.push('replace');}),pushState:vi.fn((s:unknown)=>{h.state=s;calls.push('push');})};
  anchorSetupHistory(h as never,'/owner?x=1');
  expect(calls).toEqual(['replace','push']);
  anchorSetupHistory(h as never,'/owner?x=1');
  expect(calls).toEqual(['replace','push']);
 });
});

// Forward keeps an edited limit: the limits form keeps its draft for this visit.
describe('the limits form keeps an edited amount',()=>{
 it('survives a remount',async()=>{
  const m=new Map<string,string>();
  vi.stubGlobal('sessionStorage',{getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>void m.set(k,v),removeItem:(k:string)=>void m.delete(k)});
  const presets={spec_revision:'t',money_unit:'USD',tiers:[{id:'cautious',values:{}},{id:'balanced',values:{}}]} as never;
  const mount=async()=>{let r!:ReturnType<typeof create>;await act(async()=>{r=create(<MandateLimits why="w" presets={presets} propose={vi.fn()} readPending={async()=>({proposals:[]})}/>);});await act(async()=>{await Promise.resolve();await Promise.resolve();});return r;};
  let r=await mount();
  const input=()=>r.root.findAll(n=>n.type==='input'&&n.props.inputMode==='decimal')[0];
  await act(async()=>{input().props.onChange({target:{value:'2500'}});});
  await act(async()=>r.unmount());
  r=await mount();
  expect(input().props.value).toBe('2500');
  await act(async()=>r.unmount());
  vi.unstubAllGlobals();
 });
});
