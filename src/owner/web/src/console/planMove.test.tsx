import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import type {BillingStatus,LayerAdd,PlanLayout} from '../api';
import {MOVE_FAILED,PLAN_UNREADABLE,moveToLayers} from './planMove';
import {PlanSection} from './RulesPage';

const SAFE='base-safe';
const pro:LayerAdd={package_id:'dialectic/orbit-pro',name:'Orbit Pro',curator:'dialectic',min_tier:'pro'};
const trading:LayerAdd={package_id:'dialectic/orbit-pro-trading',name:'Orbit Pro Trading',curator:'dialectic',min_tier:'pro'};
const free:LayerAdd={package_id:'dialectic/orbit-free',name:'Orbit Free',curator:'dialectic',min_tier:'free'};
const billing=(rank:number|null):BillingStatus=>({safe:SAFE,safe_source:'x',safe_address:'0x1',curators:rank===null?[]:[{curator:'dialectic',read:'reported',safe_binding:{matches:true},package_access:{status:'verified',rank}} as never]});

function deps(status:BillingStatus,fail?:string){
 const calls:[string,Record<string,unknown>][]=[];
 const staged:unknown[]=[];
 const changePlan=vi.fn();
 return {calls,staged,changePlan,d:{
  call:async <T,>(tool:string,args:Record<string,unknown>)=>{calls.push([tool,args]);if(tool===fail)throw new Error('raw rpc');return (tool==='get_billing_status'?status:{}) as T;},
  stage:async(i:unknown)=>{staged.push(i);},
  changePlan,
 }};
}

describe('T6.3: move to the next plan in one approval',()=>{
 it('installs every layer and stages them as one permissions change',async()=>{
  const t=deps(billing(2));
  expect(await moveToLayers(SAFE,8453,[pro,trading],t.d)).toBe('staged');
  expect(t.calls.map(c=>c[0])).toEqual(['get_billing_status','install_package','install_package']);
  expect(t.staged).toEqual([{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/orbit-pro','dialectic/orbit-pro-trading']}]);
  expect(t.changePlan).not.toHaveBeenCalled();
 });
 it('a plan that doesn’t cover it goes to the plan change first, and nothing is staged',async()=>{
  const t=deps(billing(1));
  expect(await moveToLayers(SAFE,8453,[pro],t.d)).toBe('plan_change');
  expect(t.changePlan).toHaveBeenCalledWith(expect.objectContaining({packageId:'dialectic/orbit-pro',tier:'pro'}));
  expect(t.calls.map(c=>c[0])).toEqual(['get_billing_status']);
  expect(t.staged).toEqual([]);
 });
 it('an unreadable plan or a failed install changes nothing, in plain words',async()=>{
  const unread=deps(billing(null));
  await expect(moveToLayers(SAFE,8453,[pro],unread.d)).rejects.toThrow(PLAN_UNREADABLE);
  expect(unread.staged).toEqual([]);
  const broken=deps(billing(2),'install_package');
  await expect(moveToLayers(SAFE,8453,[pro],broken.d)).rejects.toThrow(MOVE_FAILED);
  expect(broken.staged).toEqual([]);
 });
 it('free layers need no plan check',async()=>{
  const t=deps(billing(null));
  expect(await moveToLayers(SAFE,8453,[free],t.d)).toBe('staged');
  expect(t.calls.map(c=>c[0])).toEqual(['install_package']);
 });
});

const layout=(over:Partial<PlanLayout>={}):PlanLayout=>({safe:SAFE,current_tier:'basic',current_words:'Basic',style:'Investing',style_needed:false,layout_move:null,
 upgrade:{tier:'pro',words:'Move to Pro',adds:[pro],note:null},smaller_plan:'Moving to a smaller plan isn’t available yet.',...over});

describe('Your plan on the Rules page',()=>{
 it('offers the next plan in one approval and says a smaller plan isn’t available yet',()=>{
  const html=renderToStaticMarkup(<PlanSection layout={layout()} busy={false} line={null} onMove={()=>{}}/>);
  for(const t of ['Your plan','Basic','Investing','Move to Pro adds Orbit Pro, in one approval.','Moving to a smaller plan isn’t available yet.'])expect(html).toContain(t);
  expect(html).not.toMatch(/dialectic\/|downgrade|Move to Basic|Move to Free/i);
  expect((html.match(/<button/g)??[]).length).toBe(1);
 });
 it('offers the new layout beside the old packages, and says when the style is missing',()=>{
  const html=renderToStaticMarkup(<PlanSection layout={layout({layout_move:{adds:[free]},upgrade:null,smaller_plan:null})} busy={false} line={null} onMove={()=>{}}/>);
  expect(html).toContain('Move to the new layout');
  expect(html).not.toContain('smaller plan');
  const none=renderToStaticMarkup(<PlanSection layout={layout({style:null,style_needed:true,upgrade:null})} busy={false} line={null} onMove={()=>{}}/>);
  expect(none).toContain('Your agent’s style isn’t recorded yet');
  expect(none).not.toContain('<button');
 });
 it('the layout notice and the Rules page both lead to it',()=>{
  const src=readFileSync(join(__dirname,'Console.tsx'),'utf8');
  expect(src).toContain("if(action.to==='layout'){navigate({page:'rules',");
  expect(src).toContain('moveToLayers(at.safe,at.chainId,adds,');
  expect(src).toContain("navigate(settingsRoute('pending-changes',at))");
 });
});
