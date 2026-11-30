import {describe,expect,it} from 'vitest';
import type {NeedItem,TimelineEntry} from '../api';
import {matches,metaLine,reviewTiming,timelineDays,transactionLink,waitingCount} from './timelineModel';

// Fixed local test time (15:00).
const NOW=new Date(2026,9,26,15,0).getTime();
const at=(d:number,h:number,m=0)=>new Date(2026,9,d,h,m).getTime()/1000;
const e=(id:string,category:TimelineEntry['category'],time:number,over:Partial<TimelineEntry>={}):TimelineEntry=>({id,category,time,title:`T ${id}`,line:'Done',network:'base',...over});

describe('Activity days and folding',()=>{
 it('groups by the owner’s day: Today, Yesterday, then dates',()=>{
  const days=timelineDays([e('a','done',at(26,13)),e('b','done',at(25,18)),e('c','done',at(23,9))],'all',NOW);
  expect(days.map(d=>d.label)).toEqual(['Today','Yesterday',expect.stringMatching(/23/)]);
 });
 it('folds the same routine or failed line within a day, never across days, and never done or waiting lines',()=>{
  const same={title:'Gas top-up',line:'Done'};
  const fail={title:'Swap',line:'Didn’t go through',dismiss_id:null};
  const entries=[
   e('g1','info',at(26,14),same),e('g2','info',at(26,13),same),e('g3','info',at(26,12),same),
   e('f1','failed',at(26,11),{...fail,dismiss_id:'f1'}),e('f2','failed',at(26,10),{...fail,dismiss_id:'f2'}),
   e('d1','done',at(26,9),{title:'Repay USDC'}),e('d2','done',at(26,8),{title:'Repay USDC'}),
   e('g4','info',at(25,14),same),
  ];
  const [today,yesterday]=timelineDays(entries,'all',NOW);
  expect(today.lines.map(l=>[l.title,l.count])).toEqual([['Gas top-up',3],['Swap',2],['Repay USDC',1],['Repay USDC',1]]);
  expect(today.lines[1].clearIds).toEqual(['f1','f2']);
  expect(yesterday.lines[0].count).toBe(1);
  expect(metaLine(today.lines[0])).toMatch(/^Done · 3 times · /);
 });
 it('a different network or line is a different thing',()=>{
  const days=timelineDays([e('a','info',at(26,14),{title:'Gas top-up'}),e('b','info',at(26,13),{title:'Gas top-up',network:'mainnet'}),e('c','info',at(26,12),{title:'Gas top-up',line:'Refunded'})],'all',NOW);
  expect(days[0].lines).toHaveLength(3);
 });
});

describe('filters',()=>{
 const all=[e('w','waiting',5),e('d','done',4),e('s','stopped',3),e('f','failed',2),e('p','payment',1),e('i','info',0),e('g','progress',0)];
 it('Needs you, Done, Stopped (limits and failures), Payments',()=>{
  const ids=(f:Parameters<typeof matches>[1])=>all.filter(x=>matches(x,f)).map(x=>x.id);
  expect(ids('all')).toHaveLength(7);
  expect(ids('needs')).toEqual(['w']);expect(ids('done')).toEqual(['d']);expect(ids('stopped')).toEqual(['s','f']);expect(ids('payments')).toEqual(['p']);
  expect(waitingCount(all)).toBe(1);
 });
});

describe('review timing and links',()=>{
 const need=(mode:string,resolve:number|null,expires:number):NeedItem=>({id:'review:x',kind:'review',title:'Swap',since:0,review:{id:'x',mode,resolve_after:resolve,expires_unix:expires}});
 it('says when a review goes ahead, or how long it waits',()=>{
  expect(reviewTiming(need('veto_window',at(26,15,30),at(27,15)),NOW)).toBe(`Goes ahead at ${new Date(2026,9,26,15,30).toLocaleTimeString([], {hour:'2-digit',minute:'2-digit'})} unless you reject it`);
  expect(reviewTiming(need('explicit_approval',null,at(27,9)),NOW)).toMatch(/^Waits for you until \S/);
  expect(reviewTiming({id:'p',kind:'signature',title:'x',since:0},NOW)).toBeNull();
 });
 it('only offers a plain https explorer link',()=>{
  expect(transactionLink({transaction:'https://basescan.org/tx/0xabc'})).toBe('https://basescan.org/tx/0xabc');
  expect(transactionLink({transaction:'javascript:alert(1)'})).toBeNull();
  expect(transactionLink({transaction:'0xabc'})).toBeNull();
  expect(transactionLink(null)).toBeNull();
 });
});
