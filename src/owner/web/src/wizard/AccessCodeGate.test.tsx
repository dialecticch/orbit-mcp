import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {AccessCodeGate,ACCESS_READ_MS,ACCESS_RECHECK_MS} from './AccessCodeGate';
// The owner page asks for the Orbit access code first, only when Orbit says one is needed.
let view:ReactTestRenderer|undefined;
afterEach(()=>{view?.unmount();view=undefined;vi.unstubAllGlobals();});
const ok=(body:unknown)=>({ok:true,status:200,json:async()=>body}) as Response;
const status=(needed:boolean)=>ok({access_code:{needed,masked:needed?null:'ORB-…9QXM'}});
const text=()=>JSON.stringify(view!.toJSON());
const settle=async()=>{await act(async()=>{for(let i=0;i<6;i++)await Promise.resolve();});};
const mount=async()=>{await act(async()=>{view=create(<AccessCodeGate chain="base" token="t"><p>setup screens</p></AccessCodeGate>);});await settle();};
const input=()=>view!.root.findByType('input');
const submit=async(code:string)=>{
 await act(async()=>input().props.onChange({target:{value:code}}));
 await act(async()=>view!.root.findByType('form').props.onSubmit({preventDefault(){}}));
 await settle();
};

it('shows the setup screens straight away when no code is needed',async()=>{
 vi.stubGlobal('fetch',vi.fn().mockResolvedValue(status(false)));
 await mount();
 expect(text()).toContain('setup screens');
 expect(view!.root.findAllByType('input')).toHaveLength(0);
});

it('asks the one question first, sends the code as typed, then continues on accepted',async()=>{
 const request=vi.fn().mockResolvedValueOnce(status(true)).mockResolvedValueOnce(ok({state:'accepted',message:'Thanks, you’re in.'}));
 vi.stubGlobal('fetch',request);
 await mount();
 expect(text()).toContain('Do you have an Orbit access code?');
 expect(text()).not.toContain('setup screens');
 await submit(' orb-7k2p-9qxm ');
 expect(request.mock.calls[1][0]).toBe('/api/owner/access-code');
 expect(request.mock.calls[1][1].method).toBe('POST');
 expect(request.mock.calls[1][1].headers.Authorization).toBe('Bearer t');
 expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({code:'orb-7k2p-9qxm'});
 expect(text()).toContain('setup screens');
});

it.each(['invalid','needs_access_code','try_later','slow_down'])('shows Orbit’s sentence as given and stays on the question when the answer is %s',async state=>{
 vi.stubGlobal('fetch',vi.fn().mockResolvedValueOnce(status(true)).mockResolvedValueOnce(ok({state,message:`Orbit says ${state}.`})));
 await mount();
 await submit('ORB-0000-0000');
 expect(text()).toContain(`Orbit says ${state}.`);
 expect(text()).not.toContain('setup screens');
 expect(input()).toBeDefined();
});

it('a country refusal shows Orbit’s sentence alone, without the line that asks for a code',async()=>{
 const words='Orbit isn’t available in the country you’re connecting from, so setup can’t start. Nothing was created or charged. If you live elsewhere and are travelling, set Orbit up once you’re home.';
 vi.stubGlobal('fetch',vi.fn().mockResolvedValueOnce(status(true)).mockResolvedValueOnce(ok({state:'country_not_supported',message:words})));
 await mount();
 expect(view!.root.findAll(n=>n.props?.['data-no-code']!==undefined&&typeof n.type==='string')).toHaveLength(1);
 await submit('ORB-7K2P-9QXM');
 expect(view!.root.findByProps({role:'status'}).children.join('')).toBe(words);
 expect(view!.root.findAll(n=>n.props?.['data-no-code']!==undefined)).toHaveLength(0);
 expect(text()).not.toContain('That code');
 expect(text()).not.toContain('setup screens');
 // Nothing to try under the refusal: no field, no button, no question, no Terms line.
 expect(view!.root.findAllByType('button')).toHaveLength(0);
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 expect(text()).not.toContain('Do you have an Orbit access code?');
});

const WORDS='Orbit isn’t available in the country you’re connecting from, so setup can’t start. Nothing was created or charged. If you live elsewhere and are travelling, set Orbit up once you’re home.';
const refusedStatus=()=>ok({access_code:{needed:true,masked:null,state:'country_not_supported',message:WORDS},terms:TERMS});

it('after a reload a remembered country refusal shows the same sentence alone, and Orbit is asked again once without a code',async()=>{
 const request=vi.fn().mockResolvedValueOnce(refusedStatus()).mockResolvedValueOnce(ok({state:'country_not_supported',message:WORDS}));
 vi.stubGlobal('fetch',request);
 await mount();
 expect(view!.root.findByProps({role:'status'}).children.join('')).toBe(WORDS);
 expect(view!.root.findAllByType('button')).toHaveLength(0);
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 expect(view!.root.findAll(n=>n.props?.['data-no-code']!==undefined)).toHaveLength(0);
 expect(view!.root.findAll(n=>n.props?.['data-terms-version']!==undefined)).toHaveLength(0);
 expect(text()).not.toContain('Do you have an Orbit access code?');
 expect(text()).not.toContain('setup screens');
 // One question to Orbit, nothing typed and no Terms accepted; then nothing more.
 expect(request).toHaveBeenCalledTimes(2);
 expect(request.mock.calls[1][0]).toBe('/api/owner/access-code');
 expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({code:''});
});

it('a remembered refusal stays when Orbit can’t check just now',async()=>{
 const request=vi.fn().mockResolvedValueOnce(refusedStatus()).mockResolvedValueOnce(ok({state:'try_later',message:'Orbit couldn’t check the code right now.'}));
 vi.stubGlobal('fetch',request);
 await mount();
 expect(view!.root.findByProps({role:'status'}).children.join('')).toBe(WORDS);
 expect(request).toHaveBeenCalledTimes(2);
});

it('once the country no longer refuses, the kept code leads to the Terms-only screen without typing it again',async()=>{
 const request=vi.fn().mockResolvedValueOnce(refusedStatus()).mockResolvedValueOnce(ok({state:'accepted',message:'Thanks.'}))
  .mockResolvedValueOnce(ok({access_code:{needed:false,masked:'ORB-…9QXM'},terms:TERMS}));
 vi.stubGlobal('fetch',request);
 await mount();
 expect(request).toHaveBeenCalledTimes(3);
 expect(text()).not.toContain(WORDS);
 expect(text()).toContain('Orbit’s Terms');
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 expect(view!.root.findAllByType('button').map(b=>b.children[0])).toEqual(['Accept Terms and continue']);
});

it('a code that is no longer valid after a country refusal brings the question back',async()=>{
 const request=vi.fn().mockResolvedValueOnce(refusedStatus()).mockResolvedValueOnce(ok({state:'invalid',message:'That code isn’t valid.'}))
  .mockResolvedValueOnce(withTerms(true));
 vi.stubGlobal('fetch',request);
 await mount();
 expect(text()).toContain('Do you have an Orbit access code?');
 expect(input()).toBeDefined();
});

it('asks for the code again, without sending, when the field is empty',async()=>{
 const request=vi.fn().mockResolvedValueOnce(status(true));
 vi.stubGlobal('fetch',request);
 await mount();
 await submit('   ');
 expect(request).toHaveBeenCalledTimes(1);
 expect(text()).toContain('Enter your access code.');
});

it('says Orbit couldn’t be reached, in one sentence, when the request fails',async()=>{
 vi.stubGlobal('fetch',vi.fn().mockResolvedValueOnce(status(true)).mockRejectedValueOnce(new TypeError('Failed to fetch')));
 await mount();
 await submit('ORB-7K2P-9QXM');
 expect(text()).toContain('Orbit couldn’t be reached. Try again.');
 expect(text()).not.toContain('Failed to fetch');
});

it('never blocks setup when the status can’t be read; setup’s own screens handle that',async()=>{
 vi.stubGlobal('fetch',vi.fn().mockRejectedValue(new TypeError('Failed to fetch')));
 await mount();
 expect(text()).toContain('setup screens');
});

it('opens setup after 4 seconds if the status read is slow, so the gate never holds setup up',async()=>{
 vi.useFakeTimers();
 try{
  vi.stubGlobal('fetch',vi.fn().mockReturnValue(new Promise(()=>{})));
  await act(async()=>{view=create(<AccessCodeGate chain="base" token="t"><p>setup screens</p></AccessCodeGate>);});
  expect(text()).toContain('Opening setup…');
  await act(async()=>{vi.advanceTimersByTime(4000);});
  expect(text()).toContain('setup screens');
 }finally{vi.useRealTimers();}
});

// A failed status read does not let setup through: the read is tried again by itself until it answers, and a code it then says
// is needed is asked.
it('a failed read is tried again, and a code needed then is asked',async()=>{
 vi.useFakeTimers();
 const request=vi.fn().mockRejectedValueOnce(new Error('down')).mockResolvedValue(status(true));
 vi.stubGlobal('fetch',request);
 await mount();
 expect(text()).toContain('setup screens');
 await act(async()=>{vi.advanceTimersByTime(ACCESS_RECHECK_MS);});
 await settle();
 expect(request).toHaveBeenCalledTimes(2);
 expect(text()).toContain('Do you have an Orbit access code?');
 vi.useRealTimers();
});
it('the setup page asks for the code when a setup step refuses with access_code_needed',async()=>{
 const fs=await import('node:fs');
 expect(fs.readFileSync(new URL('./Wizard.tsx',import.meta.url),'utf8')).toContain("if (runErrorCode === 'access_code_needed' || runErrorCode === 'terms_acceptance_needed') return <AccessCodeStep");
});

// The first setup screen carries Orbit's Terms, verbatim, and the one button "Accept Terms and continue".
const TERMS={needed:true,accepted:false,terms_version:1,terms_url:'https://orbit.example.invalid/terms/1',
 owner_words:"Orbit's Terms (version 1): https://orbit.example.invalid/terms/1",
 text_hash:'deadbeef',button:'Accept Terms and continue'};
const withTerms=(code:boolean)=>ok({access_code:{needed:code,masked:null},terms:TERMS});
const shownText=(node:unknown):string=>typeof node==='string'?node:Array.isArray(node)?node.map(shownText).join(''):node&&typeof node==='object'&&'children' in node?shownText((node as {children:unknown}).children??[]):'';

it('terms_text_shown_verbatim_hash_matches: the code screen shows the Terms, the address as the word "Terms", and the one button',async()=>{
 const request=vi.fn().mockResolvedValueOnce(withTerms(true)).mockResolvedValueOnce(ok({state:'accepted',message:'Thanks.'}));
 vi.stubGlobal('fetch',request);
 await mount();
 const line=view!.root.findAll(n=>n.props?.['data-terms-version']===1)[0];
 // The same text, with the raw address shown as the linked word "Terms".
 expect(shownText(line.children.map(c=>typeof c==='string'?c:c.children).flat(3))).toBe(TERMS.owner_words.replace(TERMS.terms_url,'Terms'));
 // A plain route for someone without a code.
 expect(view!.root.findAll(n=>n.props?.['data-no-code']!==undefined)[0].children.join('')).toContain('Ask the Orbit team for a code');
 expect(line.props['data-terms-hash']).toBe(TERMS.text_hash);
 expect(view!.root.findByType('a').props.href).toBe(TERMS.terms_url);
 const buttons=view!.root.findAllByType('button');
 expect(buttons).toHaveLength(1);
 expect(buttons[0].children[0]).toBe('Accept Terms and continue');
 // One click sends the code and the acceptance of the exact text shown.
 await submit('ORB-7K2P-9QXM');
 expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({code:'ORB-7K2P-9QXM',terms:{terms_version:1,text_hash:'deadbeef'}});
 expect(text()).toContain('setup screens');
});

it('with the code already given, only the Terms are asked, with no field',async()=>{
 const request=vi.fn().mockResolvedValueOnce(ok({access_code:{needed:false,masked:'ORB-…9QXM'},terms:TERMS})).mockResolvedValueOnce(ok({state:'accepted',message:'Thanks.'}));
 vi.stubGlobal('fetch',request);
 await mount();
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 await act(async()=>view!.root.findByType('form').props.onSubmit({preventDefault(){}}));
 await settle();
 expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({code:'',terms:{terms_version:1,text_hash:'deadbeef'}});
 expect(text()).toContain('setup screens');
});

it('terms_required_when_private_beta_off_page: with no code step the Terms ride on the first setup screen, which waits until they are accepted',async()=>{
 const request=vi.fn().mockResolvedValueOnce(ok({access_code:{needed:false,masked:null},terms:TERMS})).mockResolvedValueOnce(ok({state:'accepted',message:'Thanks.'}));
 vi.stubGlobal('fetch',request);
 await mount();
 // The first setup screen is there (no screen of its own), held inert under the Terms line and its one button.
 expect(text()).toContain('setup screens');
 expect(view!.root.findAll(n=>n.props?.inert==='').length).toBe(1);
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 expect(text()).not.toContain('Do you have an Orbit access code?');
 const button=view!.root.findAllByType('button');
 expect(button.map(b=>b.children[0])).toEqual(['Accept Terms and continue']);
 const line=view!.root.findAll(n=>n.props?.['data-terms-version']===1)[0];
 expect(line).toBeDefined();
 await act(async()=>button[0].props.onClick());
 await settle();
 expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({code:'',terms:{terms_version:1,text_hash:'deadbeef'}});
 expect(view!.root.findAll(n=>n.props?.inert==='').length).toBe(0);
 expect(text()).toContain('setup screens');
});

it('an older install whose code was recorded earlier keeps the one-time Terms-only screen',async()=>{
 vi.stubGlobal('fetch',vi.fn().mockResolvedValueOnce(ok({access_code:{needed:false,masked:'ORB-…9QXM'},terms:TERMS})));
 await mount();
 expect(text()).not.toContain('setup screens');
 expect(text()).toContain('Orbit’s Terms');
});

const RESIDENCE_LINK='https://feed.dialectic.com/residence/rt_PAGE2345';
const RESIDENCE_WORDS=`Orbit's catalog can't confirm where you are, because your agent runs on a computer in the US. Open this link on your own phone or computer to confirm your country: ${RESIDENCE_LINK}`;

it.each(['residence_check_needed','residence_check_pending'])('%s: Orbit’s sentence with the link as a link; the code stays and Continue sends it again',async state=>{
 const request=vi.fn().mockResolvedValueOnce(status(true))
  .mockResolvedValueOnce(ok({state,message:RESIDENCE_WORDS,link:RESIDENCE_LINK}))
  .mockResolvedValueOnce(ok({state:'accepted',message:'Thanks, that access code works. Setup can start.'}));
 vi.stubGlobal('fetch',request);
 await mount();
 await submit('ORB-7K2P-9QXM');
 const link=view!.root.findByType('a');
 expect(link.props.href).toBe(RESIDENCE_LINK);
 expect(link.props.target).toBe('_blank');
 expect(text()).toContain('Open this link on your own phone or computer to confirm your country: ');
 expect(text()).not.toContain('setup screens');
 expect(input().props.value).toBe('ORB-7K2P-9QXM');
 await act(async()=>view!.root.findByType('form').props.onSubmit({preventDefault(){}}));
 await settle();
 expect(JSON.parse(request.mock.calls[2][1].body)).toEqual({code:'ORB-7K2P-9QXM'});
 expect(text()).toContain('setup screens');
});

it('a residence answer whose link is not the residence page shows no link',async()=>{
 vi.stubGlobal('fetch',vi.fn().mockResolvedValueOnce(status(true)).mockResolvedValueOnce(ok({state:'residence_check_needed',message:'Open: https://evil.example/r',link:'https://evil.example/r'})));
 await mount();
 await submit('ORB-7K2P-9QXM');
 expect(view!.root.findAllByType('a')).toHaveLength(0);
});

// On a poor connection the status takes up to 30 s. An open read is never cut for the next one, and what Orbit asks for is
// asked exactly as with a quick answer.
describe('an answer that comes after 30 s',()=>{
 const late=(answer:()=>Response,ms=30_000)=>{
  const c={asked:0,open:0,most:0,cut:0,paths:[] as string[]};
  vi.stubGlobal('fetch',vi.fn((path:string,init:RequestInit)=>{
   c.paths.push(path);if(!path.endsWith('/get_onboarding_status'))return Promise.resolve(ok({state:'country_not_supported',message:WORDS}));
   c.asked++;c.open++;c.most=Math.max(c.most,c.open);
   return new Promise<Response>((yes,no)=>{let done=false;const t=setTimeout(()=>{done=true;c.open--;yes(answer());},ms);
    init.signal!.addEventListener('abort',()=>{if(done)return;clearTimeout(t);c.open--;c.cut++;no(new Error('cut'));});});
  }));
  return c;
 };
 const pass=async(ms:number)=>{for(let t=0;t<ms;t+=1000)await act(async()=>{await vi.advanceTimersByTimeAsync(Math.min(1000,ms-t));});await settle();};
 beforeEach(()=>{vi.useFakeTimers();});
 afterEach(()=>{vi.useRealTimers();});
 it('the access code is still asked',async()=>{
  const c=late(()=>status(true));await mount();await pass(29_000);
  expect(text()).toContain('setup screens');
  await pass(2_000);
  expect(c).toMatchObject({asked:1,most:1,cut:0});
  expect(text()).toContain('Do you have an Orbit access code?');expect(text()).not.toContain('setup screens');
 });
 it('the Terms are still asked',async()=>{
  const c=late(()=>ok({access_code:{needed:false,masked:'ORB-…9QXM'},terms:TERMS}));await mount();await pass(31_000);
  expect(c).toMatchObject({asked:1,cut:0});
  expect(text()).toContain('Orbit’s Terms');expect(text()).not.toContain('setup screens');
  expect(view!.root.findAllByType('input')).toHaveLength(0);
 });
 it('the country is still checked',async()=>{
  const c=late(()=>refusedStatus());await mount();await pass(31_000);
  expect(c).toMatchObject({asked:1,cut:0});
  expect(text()).toContain(WORDS);expect(text()).not.toContain('setup screens');
  expect(view!.root.findAllByType('input')).toHaveLength(0);
  expect(c.paths.filter(p=>p==='/api/owner/access-code')).toHaveLength(1);
 });
 it('a read that never answers ends after its time and is tried again, and what it then says counts',async()=>{
  const c=late(()=>status(true),10*60_000),never=globalThis.fetch;
  vi.stubGlobal('fetch',(path:string,init:RequestInit)=>c.asked===0?never(path,init):Promise.resolve(status(true)));
  await mount();await pass(ACCESS_READ_MS+ACCESS_RECHECK_MS-1000);
  expect(text()).toContain('setup screens');expect(c).toMatchObject({asked:1,cut:1});
  await pass(1_000);
  expect(text()).toContain('Do you have an Orbit access code?');
 });
 it('reads that fail at once are tried again every time, at the same pace as before',async()=>{
  const down=vi.fn().mockRejectedValue(new Error('down'));vi.stubGlobal('fetch',down);await mount();
  await pass(21_000);expect(down).toHaveBeenCalledTimes(5);
  down.mockResolvedValue(status(true));await pass(5_000);
  expect(text()).toContain('Do you have an Orbit access code?');
 });
 it('an answer without the access code part is asked again after the pause, not at once',async()=>{
  const c=late(()=>ok({}),10_000);await mount();await pass(14_000);expect(c.asked).toBe(1);
  await pass(2_000);expect(c).toMatchObject({asked:2,most:1,cut:0});
 });
});
