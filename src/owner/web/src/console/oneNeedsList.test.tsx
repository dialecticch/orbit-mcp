// One Needs-you list for this page and the paired page: Orbit's, whole, with this page's buttons on it.
import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
import type {HomeSummary,NeedItem,ProtectionNetwork,TermsStatus} from '../api';
import {termsPending} from './TermsAccept';
import {needsUnread,wholeList,type NeedsYouItem} from './homeModel';
import {NeedsYouCard,bellNeeds} from './NeedsYouCard';
import {NEEDS_MAYBE_MORE,NEEDS_UNREAD,TERMS_WAITING,bellNote,leadSentence,pageProtection} from './HomePage';
import {NeedsBell} from './OwnerShell';
import {protectionLine} from './readState';
import type {SafeScope} from './ownerNavigation';

const HYPER={safe:'hyper-safe',chain:'hyperevm'} as SafeScope,scopes=[HYPER];
const item=(id:string,title:string,open:string|null=null)=>({id,kind:'notice',title,since:0,open,open_safe:'hyper-safe'}) as unknown as NeedItem;
const server=[item('protection:hyper-safe','Protection on HyperEVM needs network fees','protection'),item('backup:hyper-safe','Save your backup','recovery'),item('setup:hyper-safe','Finish setting up HyperEVM','wallets'),item('root:hyper-safe','Approve a permissions update on HyperEVM','changes'),item('n:1','A notice','billing')];
const own:NeedsYouItem[]=[{id:'backup:hyper-safe',title:'Save your backup',action:{label:'Save your backup',to:{kind:'open',to:'recovery',scope:HYPER}}},{id:'plan-due',title:'Your Pro plan needs renewing',action:{label:'Renew Pro',to:{kind:'renew',tier:'pro'}}}];

describe('one Needs-you list',()=>{
 it('the whole list from Orbit is the list: nothing added, nothing twice, each with its button',()=>{
  const l=wholeList(server,true,own,scopes);
  expect(l.page).toEqual([]);
  expect(l.server!.map(i=>i.id)).toEqual(server.map(i=>i.id));
  const onPage=vi.fn(),html=renderToStaticMarkup(<NeedsYouCard server={l.server!.slice(0,3)} page={[]} onPage={onPage} onChanged={vi.fn()}/>);
  for(const label of ['Open protection','Save your backup','Continue setup'])expect(html).toContain(`>${label}</button>`);
  // The generic label for a wallets target never stands on a setup item.
  expect(html).not.toContain('Confirm approval keys');
  bellNeeds(l.server!,l.page,onPage,vi.fn()).forEach(n=>n.onOpen());
  expect(onPage.mock.calls.map(c=>c[0])).toEqual([{kind:'open',to:'protection',scope:HYPER},{kind:'open',to:'recovery',scope:HYPER},{kind:'setup',scope:HYPER},{kind:'root-update',scope:HYPER},{kind:'open',to:'billing',safe:'hyper-safe'}]);
 });
 it('a due plan keeps Renew, from the page’s own reading',()=>{
  expect(wholeList([item('plan-due','Your Pro plan needs renewing','billing')],true,own,scopes).server![0].page_action).toEqual({label:'Renew Pro',to:{kind:'renew',tier:'pro'}});
 });
 it('an Orbit that doesn’t send the whole list, or couldn’t read it: the page’s own items stay',()=>{
  expect(wholeList([],false,own,scopes)).toEqual({server:[],page:own});
  expect(wholeList(null,true,own,scopes)).toEqual({server:null,page:own});
 });
 it('never "Nothing needs you" when Orbit couldn’t check everything',()=>{
  const ok={needs_read:true,not_read:[]};
  expect(needsUnread({needs_you:[],overview:ok})).toBe(false);
  expect(needsUnread({needs_you:[]})).toBe(false);
  for(const s of [{needs_you:null},{needs_you:null,overview:ok},{needs_you:[],overview:{...ok,needs_read:false}},{needs_you:[],overview:{needs_read:true}},{needs_you:[],overview:{...ok,not_read:[{what:'setup'}]}}])expect(needsUnread(s)).toBe(true);
  expect(leadSentence({agent:'running',needs:0,unread:true})[0]).toBe(NEEDS_UNREAD);
  expect(leadSentence({agent:'running',needs:null,unread:true})[0]).toBe(NEEDS_UNREAD);
  expect(leadSentence({agent:'running',needs:2,unread:true})).toEqual(['2 things need you.',NEEDS_MAYBE_MORE]);
 });
});

describe('the Terms still open',()=>{
 it('the title never says nothing needs the owner below the Terms banner, and doesn’t count them',()=>{
  expect(leadSentence({agent:'running',needs:0,termsOpen:true})).toEqual([TERMS_WAITING,'']);
  expect(leadSentence({agent:'running',needs:1,termsOpen:true})[0]).toBe('One thing needs you.');
  expect(leadSentence({agent:'running',needs:0})[0]).toBe('Nothing needs you.');
 });
 it('by the banner’s own rule',()=>{
  const t=(over:object)=>({needed:true,accepted:false,...over}) as TermsStatus;
  expect([termsPending(null),termsPending(undefined),termsPending(t({pending:false})),termsPending(t({pending:true})),termsPending(t({}))]).toEqual([false,false,false,true,true]);
 });
});

describe('the bell follows the heading',()=>{
 const bell=(needs:{title:string;onOpen:()=>void}[],note:string|null)=>renderToStaticMarkup(<NeedsBell needs={needs} waiting={0} note={note} open onToggle={vi.fn()} onOverview={vi.fn()}/>);
 const s=(over:object)=>({needs_you:[],overview:{needs_read:true,not_read:[]},terms:null,...over}) as unknown as HomeSummary;
 it('empty and not fully read: says so in the menu and the label',()=>{
  const html=bell([],bellNote(s({needs_you:null}),false,0));
  expect(html).toContain(`>${NEEDS_UNREAD}</p>`);expect(html).toContain(`aria-label="Needs you. ${NEEDS_UNREAD}"`);
  expect(html).not.toMatch(/Nothing needs you|nothing waiting/);
 });
 it('items and not fully read: the list, and that there may be more',()=>{
  const html=bell([{title:'Save your backup',onOpen:vi.fn()}],bellNote(s({overview:{needs_read:true,not_read:[{what:'setup'}]}}),false,1));
  expect(html).toContain('Save your backup');expect(html).toContain(NEEDS_MAYBE_MORE);
 });
 it('no answer yet, an answer that failed, open Terms, and a true all-clear',()=>{
  expect(bellNote(null,false,0)).toBe('Checking your agent…');
  expect(bellNote(null,true,0)).toBe(NEEDS_UNREAD);
  expect(bellNote(s({}),true,0)).toBe(NEEDS_UNREAD);
  expect(bellNote(s({terms:{pending:true}}),false,0)).toBe(TERMS_WAITING);
  expect(bellNote(s({}),false,0)).toBeNull();
  expect(bell([],null)).toContain('Nothing needs you');
 });
});

describe('protection in one word',()=>{
 const n=(state:string,over:object={})=>({safe:state,chain:'base',state,read:{status:'fresh',observed_at:1},...over}) as ProtectionNetwork;
 const word=(...ns:ProtectionNetwork[])=>protectionLine(ns,'on',ns.length)?.state??null;
 it('off anywhere is said, also beside a wallet that can’t be read',()=>{
  expect(word(n('on'),n('off'))).toBe('off');
  expect(word(n('unknown'),n('off'))).toBe('off');
 });
 it('a restart that only brings new settings is still protection; a stopped or stuck check isn’t',()=>{
  expect(word(n('needs_restart',{reason:null}))).toBe('on');
  expect(word(n('needs_restart',{reason:'It stopped.'}))).toBe('off');
  expect(word(n('needs_restart',{reason:null,turned_off:true}))).toBe('off');
 });
 it('a last reading kept after a failed check: off stays off, on isn’t known',()=>{
  const stale={read:{status:'stale',observed_at:1}};
  expect(word(n('on',stale))).toBe('unread');
  expect(word(n('off',stale))).toBe('off');
 });
 it('a wallet without a reading isn’t passed over',()=>{
  expect(protectionLine([n('on')],'on',2)).toEqual({state:'unread'});
  expect(protectionLine([n('off')],'on',2)).toEqual({state:'off'});
 });
 it('the header and Overview say the same: Orbit’s own status first, for the wallets in view',()=>{
  const s={protection:{networks:[{...n('on'),safe:'a'},{...n('off'),safe:'b'}]}} as unknown as HomeSummary,read={value:[],failed:false};
  expect(pageProtection(s,read,[null,null])?.state).toBe('off');
  expect(pageProtection(s,read,[null],{safe:'a',chain:'base'} as SafeScope)?.state).toBe('on');
  expect(pageProtection(null,{value:null,failed:true},[null])?.state).toBe('unread');
  expect(pageProtection(null,{value:null,failed:false},[null])).toBeNull();
 });
 it('turning on: nothing to say yet',()=>expect(word(n('on'),n('catching_up'))).toBe(null));
});
