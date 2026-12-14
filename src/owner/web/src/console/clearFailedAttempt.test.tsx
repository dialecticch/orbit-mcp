// Clearing a failed attempt from Activity is the owner's step. Through the page's real request path (the drawer's
// button, the request function, the signature wrapper): nothing is cleared without the owner's signature, it is
// cleared after a valid one, and a refusal leaves the entry in place.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {TimelineEntry} from '../api';

afterEach(()=>{vi.unstubAllGlobals();vi.resetModules();});

const ORIGIN='http://localhost:1234',PATH='/api/owner/activity/dismiss',HEADER='x-orbit-owner-signature';
const REQUIRED={status:403,body:{code:'owner_signature_required',error:'Confirm this with your wallet to continue. Nothing was changed.'}};

/** A page on an Orbit that keeps `failed` attempts and clears one only for a request carrying `valid`. */
async function page(failed:string[],valid:string|null,refusal={status:403,body:{code:'owner_signature_invalid',error:'That signature isn’t from an approval key of this wallet. Nothing was changed.'}}) {
 const store=new Set(failed);
 const seen:{url:string;body:string;proof:string|null}[]=[];
 const fetchMock=vi.fn(async(url:string,init?:RequestInit)=>{
  const proof=new Headers(init?.headers).get(HEADER);
  seen.push({url,body:String(init?.body??''),proof});
  const answer=(a:{status:number;body:unknown})=>new Response(JSON.stringify(a.body),{status:a.status});
  if(url!==PATH)return answer({status:404,body:{}});
  if(proof===null)return answer(REQUIRED);
  if(proof!==valid)return answer(refusal);
  const body=JSON.parse(String(init?.body));
  for(const id of body.ids??[body.id])store.delete(id);
  return answer({status:200,body:{cleared:true}});
 });
 vi.stubGlobal('location',{href:`${ORIGIN}/`,origin:ORIGIN});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{}});
 vi.stubGlobal('history',{state:null,replaceState:()=>{}});
 vi.stubGlobal('window',{location:{href:`${ORIGIN}/`,origin:ORIGIN},fetch:fetchMock});
 vi.stubGlobal('fetch',fetchMock);
 const sign=await import('../ownerSign');
 sign.installOwnerSign();
 // The page calls the wrapped fetch, as it does after boot.
 vi.stubGlobal('fetch',(window as unknown as {fetch:typeof fetch}).fetch);
 const api=await import('../api');
 const {ActivityDrawer}=await import('./ActivityParts');
 return {store,seen,sign,api,ActivityDrawer};
}
const entry=(id:string)=>({id:`op:${id}`,time:1_800_000_000,title:'Swap didn’t go through',status:'failed',dismiss_id:id} as unknown as TimelineEntry);
const flat=(r:ReactTestRenderer)=>JSON.stringify(r.toJSON());
const clearButton=(r:ReactTestRenderer)=>r.root.findAll(n=>n.type==='button'&&/^Clear/.test(n.children.join('')))[0];
async function openAndClear(p:Awaited<ReturnType<typeof page>>,id:string,ids?:string[]) {
 let r!:ReactTestRenderer;
 const e=ids?{...entry(id),clearIds:ids,count:ids.length}:entry(id);
 await act(async()=>{r=create(<p.ActivityDrawer entry={e} onClose={()=>{}} onClear={async list=>{await p.api.clearOperations(list);}}/>);});
 expect(clearButton(r),'the Clear button').toBeTruthy();
 await act(async()=>{clearButton(r).props.onClick();});
 await act(async()=>{await Promise.resolve();});
 return r;
}

it('nothing is cleared without the owner’s signature: a cancelled confirmation sends nothing more',async()=>{
 const p=await page(['a1'],'GOOD');
 const asked:{path:string;body:string}[]=[];
 p.sign.onOwnerSign(q=>{asked.push({path:q.path,body:q.body});q.resolve(null);});
 const r=await openAndClear(p,'a1');
 expect(asked).toEqual([{path:PATH,body:'{"id":"a1"}'}]);
 expect(p.seen.filter(s=>s.url===PATH)).toEqual([{url:PATH,body:'{"id":"a1"}',proof:null}]);
 expect([...p.store]).toEqual(['a1']);
 expect(flat(r)).toContain('Nothing changed. Try again.');
 expect(clearButton(r),'still offered').toBeTruthy();
});

it('nothing is cleared when no confirm card is there to ask the owner',async()=>{
 const p=await page(['a1'],'GOOD');
 const r=await openAndClear(p,'a1');
 expect(p.seen.filter(s=>s.proof!==null)).toEqual([]);
 expect([...p.store]).toEqual(['a1']);
 expect(clearButton(r)).toBeTruthy();
});

it('it is cleared after a valid signature: the same request once more, carrying the owner’s answer',async()=>{
 const p=await page(['a1','b2'],'GOOD');
 p.sign.onOwnerSign(q=>q.resolve('GOOD'));
 const r=await openAndClear(p,'a1');
 expect(p.seen.filter(s=>s.url===PATH)).toEqual([{url:PATH,body:'{"id":"a1"}',proof:null},{url:PATH,body:'{"id":"a1"}',proof:'GOOD'}]);
 expect([...p.store]).toEqual(['b2']);
 expect(flat(r)).not.toContain('Nothing changed');
 expect(clearButton(r),'no longer offered').toBeUndefined();
});

it('one signature clears the attempts one line shows, and names each of them',async()=>{
 const p=await page(['a1','b2','c3'],'GOOD');
 const asked:string[]=[];
 p.sign.onOwnerSign(q=>{asked.push(q.body);q.resolve('GOOD');});
 await openAndClear(p,'a1',['a1','b2']);
 expect(asked).toEqual(['{"ids":["a1","b2"]}']);
 expect([...p.store]).toEqual(['c3']);
});

it('a refused signature leaves the entry in place and is not tried again',async()=>{
 const p=await page(['a1'],'GOOD');
 p.sign.onOwnerSign(q=>q.resolve('SIGNED-BY-SOMEONE-ELSE'));
 const r=await openAndClear(p,'a1');
 expect(p.seen.filter(s=>s.url===PATH).map(s=>s.proof)).toEqual([null,'SIGNED-BY-SOMEONE-ELSE']);
 expect([...p.store]).toEqual(['a1']);
 expect(flat(r)).toContain('Nothing changed. Try again.');
 expect(clearButton(r),'still offered').toBeTruthy();
});

it('an attempt Orbit says can’t be cleared stays, signature or not',async()=>{
 const p=await page(['a1'],'NEVER',{status:409,body:{code:'not_clearable',error:'This can’t be cleared: it may still be running, need a check, or it’s already done. Nothing was changed.'}});
 p.sign.onOwnerSign(q=>q.resolve('GOOD'));
 const r=await openAndClear(p,'a1');
 expect([...p.store]).toEqual(['a1']);
 expect(flat(r)).toContain('Nothing changed. Try again.');
 expect(clearButton(r)).toBeTruthy();
});
