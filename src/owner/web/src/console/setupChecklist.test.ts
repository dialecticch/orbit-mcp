import {describe,expect,it} from 'vitest';
import type {Envelope} from '../wizard/envelope';
import type {Stage} from '../wizard/types';
import {checklist,nextStep,stepOf} from './setupChecklist';

const st=(id:string,kind:Stage['status']['kind']='pending'):Stage=>({id,label:id,authority:'auto',status:(kind==='waiting'?{kind,on:'x',actor:'user'}:kind==='failed'?{kind,reason:'x',actor:'kit'}:{kind}) as Stage['status']});
const rail=(stages:Stage[],current:string|null,complete=false):Envelope=>({outcome:'rail',chain:'base',rail:{stages,current_stage_id:current,payment_modes:[],operator:null,complete,safe:null,tier:null,first_swap:null}});
const STAGES=['collect_inputs','routing','operator_ready','safe_deployed','module_deployed','proposer_set','batch_proposed'];

describe('onboarding in three steps',()=>{
 it('groups any rail: choices, then funding, then approvals',()=>{
  const s=STAGES.map(id=>st(id));
  expect(s.map((_,i)=>stepOf(s,i))).toEqual([1,1,2,3,3,3,3]);
  // A stage this list has never seen lands by position.
  const unknown=[st('collect_inputs'),st('something_new'),st('operator_ready'),st('another_new')];
  expect(unknown.map((_,i)=>stepOf(unknown,i))).toEqual([1,1,2,3]);
 });
 it('marks the current step and what is done',()=>{
  const s=STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending'));
  const steps=checklist(rail(s,'operator_ready'))!;
  expect(steps.map(x=>x.state)).toEqual(['done','current','todo']);
  expect(nextStep(steps)?.title).toBe('Fund it');
 });
 it('a step with a failed stage asks for attention; a complete rail is all done',()=>{
  const s=STAGES.map((id,i)=>st(id,i<3?'done':i===3?'failed':'pending'));
  expect(checklist(rail(s,'safe_deployed'))!.map(x=>x.state)).toEqual(['done','done','attention']);
  expect(checklist(rail(STAGES.map(id=>st(id,'done')),null,true))!.every(x=>x.state==='done')).toBe(true);
  expect(nextStep(checklist(rail(STAGES.map(id=>st(id,'done')),null,true))!)).toBeNull();
 });
 it('nothing started yet begins at step one; no rail shows nothing',()=>{
  expect(checklist({outcome:'not_started',chain:'base',why:'x'})!.map(x=>x.state)).toEqual(['current','todo','todo']);
  expect(checklist({outcome:'unreachable',chain:'base',why:'x',actor:'user'})).toBeNull();
  expect(checklist(null)).toBeNull();
 });
});

import {renderToStaticMarkup} from 'react-dom/server';
import {createElement} from 'react';
import {HomeSetupView} from './HomeSetup';
describe('Home setup steps',()=>{
 it('shows the three steps with the next highlighted, and nothing once setup is done',()=>{
  const s=STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending'));
  const html=renderToStaticMarkup(createElement(HomeSetupView,{steps:checklist(rail(s,'operator_ready'))!,onContinue:()=>{}}));
  for(const t of ['Set up your agent','What should your agent do?','Fund it','Approve once','Continue: Fund it'])expect(html).toContain(t);
  expect(html).toContain('data-state="current"');
  expect(renderToStaticMarkup(createElement(HomeSetupView,{steps:checklist(rail(STAGES.map(id=>st(id,'done')),null,true))!,onContinue:()=>{}}))).toBe('');
  const fresh=renderToStaticMarkup(createElement(HomeSetupView,{steps:checklist({outcome:'not_started',chain:'base',why:'x'})!,onContinue:()=>{}}));
  expect(fresh).toContain('Start: What should your agent do');
 });
});

import {fundCard} from './setupChecklist';
describe('Fund it, inside Home',()=>{
 const OP='0x'+'5'.repeat(40),SAFE='0x'+'6'.repeat(40);
 const withAddrs=(env:Envelope,operator:string|null,safe:string|null):Envelope=>env.outcome==='rail'?{...env,rail:{...env.rail,operator,safe}}:env;
 it('asks for gas to the agent wallet while the rail waits on it',()=>{
  const s=STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending'));
  expect(fundCard(withAddrs(rail(s,'operator_ready'),OP,null))).toEqual({kind:'gas',address:OP,chain:'base'});
 });
 it('asks for the dollars to the Safe at a deposit stage',()=>{
  const s=[...STAGES.map(id=>st(id,'done')),st('aha_deposit','waiting')];
  expect(fundCard(withAddrs(rail(s,'aha_deposit'),OP,SAFE))).toEqual({kind:'safe',address:SAFE,chain:'base'});
 });
 it('never shows a card without a verified address, or when nothing is awaited',()=>{
  const waiting=STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending'));
  expect(fundCard(withAddrs(rail(waiting,'operator_ready'),null,null))).toBeNull();
  expect(fundCard(withAddrs(rail(waiting,'operator_ready'),'0x'+'0'.repeat(40),null))).toBeNull();
  const deploying=STAGES.map((id,i)=>st(id,i<3?'done':i===3?'pending':'pending'));
  expect(fundCard(withAddrs(rail(deploying,'safe_deployed'),OP,null))).toBeNull();
  expect(fundCard(null)).toBeNull();
 });
 it('Home shows the card in place of sending you to the wizard',()=>{
  const s=STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending'));
  const steps=checklist(rail(s,'operator_ready'))!;
  const html=renderToStaticMarkup(createElement(HomeSetupView,{steps,onContinue:()=>{},fund:{kind:'safe',address:SAFE,chain:'base'}}));
  expect(html).toContain('data-fund="safe"');
  expect(html).toContain('a Safe smart wallet that you control');
  expect(html).toContain('See every setup detail');
  expect(html).not.toContain('co-owner');
 });
});

import {inlineScreen} from './HomeSetup';
describe('Screens 1 and 3, inside Home',()=>{
 const step=(n:1|2|3,state:'current'|'attention'='current')=>({n,title:'t',sub:'s',state});
 it('step 1 and step 3 show the live setup engine; step 2 the funding card',()=>{
  expect(inlineScreen(step(1),null,true)).toBe('engine');
  expect(inlineScreen(step(3),null,true)).toBe('engine');
  expect(inlineScreen(step(3,'attention'),null,true)).toBe('engine');
  expect(inlineScreen(step(2),{kind:'gas',address:'0x'+'5'.repeat(40),chain:'base'},true)).toBe('fund');
  expect(inlineScreen(step(2),null,true)).toBeNull();
  expect(inlineScreen(step(1),null,false)).toBeNull();
  expect(inlineScreen(null,null,true)).toBeNull();
 });
 it('Home renders the engine under the steps, and keeps a way to the full page',()=>{
  const s=['collect_inputs','routing','operator_ready'].map((id,i)=>st(id,i===0?'active':'pending'));
  const steps=checklist(rail(s,'collect_inputs'))!;
  const html=renderToStaticMarkup(createElement(HomeSetupView,{steps,onContinue:()=>{},screen:createElement('p',{id:'engine'},'engine here')}));
  expect(html).toContain('data-screen="1"');
  expect(html).toContain('engine here');
  expect(html).toContain('See every setup detail');
 });
});

describe('a fresh setup',()=>{
 it('later steps that cannot be observed yet are to do, not trouble',()=>{
  const s=[st('collect_inputs','active'),st('routing'),st('operator_ready','could_not_observe'),st('safe_deployed','could_not_observe')];
  expect(checklist(rail(s,'collect_inputs'))!.map(x=>x.state)).toEqual(['current','todo','todo']);
 });
});

import {dollarsCard} from './setupChecklist';
describe('the dollars card during Fund it (#233 (c))',()=>{
 const SAFE='0x'+'6'.repeat(40);
 it('shows the server\'s address for this network, with whose it is',()=>{
  expect(dollarsCard({chain:'base',address:SAFE,deployed:false,owned_by:'Owned by your wallets.'},'base')).toEqual({address:SAFE,chain:'base',words:'Owned by your wallets.',owners:[],threshold:null});
 });
 it('never shows an address the server couldn\'t give, or for another network',()=>{
  expect(dollarsCard({chain:'base',unavailable:'your wallets aren\'t recorded yet'},'base')).toBeNull();
  expect(dollarsCard({chain:'mainnet',address:SAFE},'base')).toBeNull();
  expect(dollarsCard({chain:'base',address:'0x'+'0'.repeat(40)},'base')).toBeNull();
  expect(dollarsCard(null,'base')).toBeNull();
 });
 it('Home shows both cards while the gas is awaited',()=>{
  const s=STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending'));
  const steps=checklist(rail(s,'operator_ready'))!;
  const html=renderToStaticMarkup(createElement(HomeSetupView,{steps,onContinue:()=>{},fund:{kind:'gas',address:'0x'+'5'.repeat(40),chain:'base'},dollars:{address:SAFE,chain:'base',words:'This is your Safe\'s address. It\'s created owned by your wallets; Orbit\'s agent never owns it.',owners:['0x'+'a'.repeat(40),'0x'+'b'.repeat(40)],threshold:2}}));
  expect(html).toContain('data-fund="gas"');
  expect(html).toContain('data-fund="dollars"');
  expect(html).toContain('Send USDC on');
  expect(html).not.toContain('co-owner');
 });
});

import {dollarsWaiting,walletsLine} from './setupChecklist';
describe('the dollars card names the wallets and waits for fees (review S1, S3)',()=>{
 const SAFE='0x'+'6'.repeat(40),A='0x'+'a'.repeat(40),B='0x'+'b'.repeat(40);
 it('names the wallets and how many approve',()=>{
  const c=dollarsCard({chain:'base',address:SAFE,owned_by:'x',owners:[A,B],threshold:2},'base')!;
  expect(walletsLine(c)).toBe(`Your approval keys: ${A} and ${B}; 2 of them approve each change.`);
  const one=dollarsCard({chain:'base',address:SAFE,owned_by:'x',owners:[A],threshold:1},'base')!;
  expect(walletsLine(one)).toBe(`Your approval keys: ${A}; it approves each change.`);
 });
 it('shows no address while fees are awaited, only the line',()=>{
  const p={chain:'base',waiting_for_fees:true,note:'Your Safe\u2019s address appears once fees have arrived.'};
  expect(dollarsCard(p,'base')).toBeNull();
  expect(dollarsWaiting(p,'base')).toBe('Your Safe\u2019s address appears once fees have arrived.');
  const s=STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending'));
  const html=renderToStaticMarkup(createElement(HomeSetupView,{steps:checklist(rail(s,'operator_ready'))!,onContinue:()=>{},fund:{kind:'gas',address:'0x'+'5'.repeat(40),chain:'base'},dollarsWait:dollarsWaiting(p,'base')}));
  expect(html).toContain('data-fund="dollars-wait"');
  expect(html).not.toContain('data-fund="dollars"');
 });
});

import {otherKeysLine} from './setupChecklist';
describe('a key that is not the connected wallet is called out',()=>{
 const A='0x'+'a'.repeat(40),B='0x'+'b'.repeat(40),C='0x'+'c'.repeat(40);
 it('says nothing when every key is the connected wallet, or none is connected',()=>{
  expect(otherKeysLine([A],A.toUpperCase().replace('0X','0x'))).toBe('');
  expect(otherKeysLine([A,B],undefined)).toBe('');
  expect(otherKeysLine([A,B],'')).toBe('');
 });
 it('names each other key in full',()=>{
  expect(otherKeysLine([A,B],A)).toBe(`Not the wallet connected here: ${B}. Continue only if you added this key.`);
  expect(otherKeysLine([A,B,C],A)).toBe(`Not the wallet connected here: ${B} and ${C}. Continue only if you added these keys.`);
  expect(otherKeysLine([B],A)).toBe(`Not the wallet connected here: ${B}. Continue only if you added this key.`);
 });
 it('shows under the dollars card',()=>{
  const steps=checklist(rail(STAGES.map((id,i)=>st(id,i<2?'done':i===2?'waiting':'pending')),'operator_ready'))!;
  const html=renderToStaticMarkup(createElement(HomeSetupView,{steps,onContinue:()=>{},fund:{kind:'gas',address:'0x'+'5'.repeat(40),chain:'base'},
   dollars:{address:'0x'+'6'.repeat(40),chain:'base',words:'x',owners:[A,B],threshold:1},dollarsNote:createElement('p',{className:'wz-small','data-other-keys':''},otherKeysLine([A,B],A))}));
  expect(html.indexOf('data-other-keys')).toBeGreaterThan(html.indexOf('data-fund="dollars"'));
  expect(html).toContain(`Not the wallet connected here: ${B}.`);
 });
});
