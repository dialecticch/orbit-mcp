import {describe,expect,it} from 'vitest';
import type {BillingStatus,OnboardingStatus} from '../api';
import {agentWord,pageNeeds,protectionNeeds,planLine,portfolioHeadline,protectionWord,topHoldings} from './homeModel';
import type {GlobalPortfolioSnapshot} from './portfolioModel';
import {approvedPortfolio} from './__fixtures__/portfolio';

const doc=(over:Partial<GlobalPortfolioSnapshot['global']>={}):GlobalPortfolioSnapshot=>({safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]},warnings:[],...over}} as unknown as GlobalPortfolioSnapshot);
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};

describe('Home: portfolio',()=>{
 it('shows the total when it reconciles',()=>{expect(portfolioHeadline(doc())).toEqual({value:'$77.24',approximate:false,unpriced:0});});
 it('marks a partial total as approximate instead of hiding it',()=>{
  const partial=doc({chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'1.00'}]}} as never);
  // A chain chart that doesn't reconcile stays on the
  // chart; the total is still exact.
  const head=portfolioHeadline(partial);expect(head.approximate).toBe(false);expect(head.value).toBe('$77.24');
  // A Safe that couldn't be read makes it approximate.
  const d=doc();const missing={...d,safes:[...d.safes,{safe:'other',error:'unreadable'}]} as never;
  const approx=portfolioHeadline(missing);expect(approx.approximate).toBe(true);expect(approx.value).toMatch(/^\$/);expect(approx.unpriced).toBe(0);
 });
 it('says nothing before the read answers',()=>{expect(portfolioHeadline(null)).toEqual({value:null,approximate:false,unpriced:0});expect(topHoldings(null)).toEqual([]);});
 it('lists at most four holdings, largest first, with the network as a tag not part of the name',()=>{
  const lines=topHoldings(doc());
  expect(lines.length).toBeLessThanOrEqual(4);
  expect(lines[0].name).toBe('SPCXc');expect(lines[0].value).toBe('$33.61');expect(lines[0].network).toBe('Base');
  for(const l of lines)expect(l.name).not.toContain(' · Base');
  expect(topHoldings(doc(),2)).toHaveLength(2);
 });
});

describe('Home: plan, protection and agent',()=>{
 const curator=(layers:object[],ok=true)=>({curator:'dialectic',package_id:'dialectic/x',endpoint:'https://e',read:'reported',safe_binding:{matches:ok},package_access:{status:'verified'},billing:{layers}});
 const status=(curators:object[]):BillingStatus=>({safe:'base-safe',safe_source:'x',safe_address:scope.address,curators} as unknown as BillingStatus);
 it('names the paid plan and its end date',()=>{
  const line=planLine(status([curator([{tier:'pro',rank:2,state:'current',next_payment_due:'2026-10-28T12:00:00Z'}])]));
  expect(line).toMatch(/^Pro until /);
  // The date is the end of the period paid for; a plan past it and still on is named without one it doesn't have.
  expect(planLine(status([curator([{tier:'pro',rank:2,state:'due'}])]))).toBe('Pro plan');
 });
 it('says Free plan only when the read says so, and nothing when it could not tell',()=>{
  expect(planLine(status([]))).toBe('Free plan');
  expect(planLine(status([curator([{tier:'basic',rank:1,state:'lapsed'}])]))).toBe('Free plan');
  expect(planLine(status([curator([],false)]))).toBeNull();
  expect(planLine(null)).toBeNull();
  expect(planLine({} as BillingStatus)).toBeNull();
 });
 it('protection is on only when every Safe says so',()=>{
  const s=(ready:boolean)=>({protection:{ready}} as unknown as OnboardingStatus);
  expect(protectionWord([s(true),s(true)])).toBe('on');expect(protectionWord([s(true),s(false)])).toBe('off');
  expect(protectionWord([s(true),null])).toBeNull();expect(protectionWord([])).toBeNull();
  const unread={protection:{ready:false,status:'unknown',reason:'Your protection wallet’s balance couldn’t be read. Check again in a moment.'}} as unknown as OnboardingStatus;
  expect(protectionWord([s(true),unread])).toBeNull();
  expect(protectionWord([s(true),{} as OnboardingStatus])).toBeNull();
 });
 it('never calls an unknown agent running',()=>{expect(agentWord('running')).toBe('Running');expect(agentWord('paused')).toBe('Paused');expect(agentWord('unknown')).toBeNull();expect(agentWord(null)).toBeNull();});
});

describe('Home: what only the page sees (each Safe’s setup status)',()=>{
 const waiting={safe:scope.safe,batch_prerequisites:{machine:scope.safe,root_update:{state:'waiting',tx_builder_json:{}}}} as unknown as OnboardingStatus;
 it('is empty when every Safe is set up',()=>{expect(pageNeeds({scopes:[scope],statuses:[null],setupDone:[true],noSafes:false})).toEqual([]);});
 it('asks to finish setup first when there is no Safe yet',()=>{
  const items=pageNeeds({scopes:[],statuses:[],setupDone:[],noSafes:true});
  expect(items[0].action?.to).toEqual({kind:'setup'});expect(items[0].title).toBe('Finish setting up your agent');
 });
 it('lists a waiting permissions update and an unfinished network',()=>{
  const other={...scope,safe:'eth-safe',chain:'mainnet',chainId:1};
  const items=pageNeeds({scopes:[scope,other],statuses:[waiting,{safe:'eth-safe'} as OnboardingStatus],setupDone:[true,false],noSafes:false});
  expect(items.map(i=>i.id)).toEqual(['root:base-safe','setup:eth-safe']);
  expect(items[0].title).toBe('Approve a permissions update on Base');
  expect(items[1].title).toBe('Finish setting up Ethereum');
 });
 it('does not ask to finish setup for a Safe whose status was not read',()=>{
  expect(pageNeeds({scopes:[scope],statuses:[null],setupDone:[false],noSafes:false})).toEqual([]);
 });
});

describe('Home: protection that needs attention (#203)',()=>{
 const st=(status:string,ready=false)=>({safe:scope.safe,protection:{ready,status,reason:'x',chain:'base'}} as unknown as OnboardingStatus);
 it('names gas and a stopped check in plain words, and nothing when it is fine or unknown',()=>{
  expect(protectionNeeds([scope],[st('needs_funding')])[0].title).toBe('Protection on Base needs network fees');
  expect(protectionNeeds([scope],[st('needs_watchdog')])[0].title).toBe('Protection isn’t running on Base');
  const with_=(o:object)=>{const s=st('needs_watchdog') as unknown as {protection:object};return {...s,protection:{...s.protection,...o}} as never;};
  expect(protectionNeeds([scope],[with_({status:'watchdog_stuck',state:'needs_restart',reason:'Why.'})])[0]).toMatchObject({title:'Protection on Base isn’t checking your wallet',detail:'Why.',action:{label:'Open protection'}});
  expect(protectionNeeds([scope],[with_({turned_off:true,reason:'Turned off since.'})])[0]).toMatchObject({title:'Protection is turned off on Base',detail:'Turned off since.'});
  expect(protectionNeeds([scope],[st('watchdog_unverified')])).toEqual([]);
  for(const s of [st('healthy',true),st('unknown'),st('unsupported_host')])expect(protectionNeeds([scope],[s])).toEqual([]);
  expect(protectionNeeds([scope],[null])).toEqual([]);
 });
 it('replaces “finish setting up” for a Safe whose only gap is protection',()=>{
  const items=pageNeeds({scopes:[scope],statuses:[st('needs_funding')],setupDone:[false],noSafes:false});
  expect(items.map(i=>i.id)).toEqual(['protection:base-safe']);
 });
});
