import {afterEach,expect,it,vi} from 'vitest';
import {captureOwnerToken} from './ownerSession';
afterEach(()=>vi.unstubAllGlobals());
function browser(href:string,storage=new Map<string,string>()) {
 const loc={href};
 const replaceState=vi.fn((_state:unknown,_unused:string,path:string)=>{loc.href=new URL(path,loc.href).href;});
 vi.stubGlobal('location',loc);
 vi.stubGlobal('history',{state:{preserved:true},replaceState});
 vi.stubGlobal('sessionStorage',{setItem:(k:string,v:string)=>storage.set(k,v),getItem:(k:string)=>storage.get(k)??null});
 return {loc,replaceState,storage};
}
it('removes only the URL credential and preserves the deep link and history state',()=>{
 const b=browser('http://localhost:8437/?tab=safes&token=secret&safe=base-safe#review');
 expect(captureOwnerToken()).toBe('secret');
 expect(b.loc.href).toBe('http://localhost:8437/?tab=safes&safe=base-safe#review');
 expect(b.replaceState).toHaveBeenCalledWith({preserved:true},'', '/?tab=safes&safe=base-safe#review');
 expect(captureOwnerToken()).toBe('secret'); // same-origin reload
});
it('does not obtain authority in an origin with no stored session',()=>{
 browser('http://localhost:8438/');expect(captureOwnerToken()).toBe('');
});
it('an explicitly opened replacement token supersedes the old session',()=>{
 const b=browser('http://localhost:8437/?token=old');captureOwnerToken();
 b.loc.href='http://localhost:8437/?token=new';expect(captureOwnerToken()).toBe('new');
 expect(captureOwnerToken()).toBe('new');
});
it('keeps only an in-memory session when browser storage is unavailable',()=>{
 const b=browser('http://localhost:8437/?token=secret');
 vi.stubGlobal('sessionStorage',{setItem:()=>{throw Error('blocked');},getItem:()=>{throw Error('blocked');}});
 expect(captureOwnerToken()).toBe('secret');expect(b.loc.href).toBe('http://localhost:8437/');
 expect(captureOwnerToken()).toBe('');
});

// The launch redirect carries the token in the FRAGMENT, which
// never reaches a server, a log or a Referer. Read it, strip it, keep the rest.
it('captures a token from the fragment and strips it, keeping the deep link',()=>{
 const b=browser('http://localhost:8437/?tab=safes#token=frag&review');
 expect(captureOwnerToken()).toBe('frag');
 expect(b.loc.href).toBe('http://localhost:8437/?tab=safes#review');
 expect(captureOwnerToken()).toBe('frag');
});
it('a fragment token alone leaves a clean address',()=>{
 const b=browser('http://localhost:8437/#token=frag');
 expect(captureOwnerToken()).toBe('frag');
 expect(b.loc.href).toBe('http://localhost:8437/');
});
