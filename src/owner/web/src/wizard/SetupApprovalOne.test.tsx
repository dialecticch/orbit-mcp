import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
const sign=vi.fn();
const conn=vi.hoisted(()=>({connected:true,open:vi.fn()}));
vi.mock('wagmi',()=>({useAccount:()=>({address:'0x'+'1'.repeat(40),isConnected:conn.connected}),useSignMessage:()=>({signMessageAsync:sign,isPending:false})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:conn.open})}));
import {SetupApprovalOne} from './SetupApprovalOne';

// One owner signature approves the spending plan and the limits together. The limits rows are shown in plain words above
// the sign button every time; the check code's parts and a new wallet's owners are shown; the exact message is signed byte for byte.
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();sign.mockReset();});
const OWNER='0x'+'a'.repeat(40),SAFE='0x'+'5'.repeat(40);
const MESSAGE='Orbit setup approval: spending plan and limits\nSafe 0x5555 on Base (8453) and HyperEVM (999, not created yet)\nUp to 0.002 ETH for gas on HyperEVM.\nLimits v2: unchanged, adding your HyperEVM Safe, counted in US dollars; …\nCheck code: 0xabc/7';
const question=(over:Record<string,unknown>={})=>({status:'needs_owner_signature',changed:false,message_to_sign:MESSAGE,
 limits_change:'Limits v2: unchanged, adding your HyperEVM Safe, counted in US dollars',limits_currency:'usd-reference',
 mandate:[{label:'Per trade',value:'Up to $500'},{label:'Each day',value:'Up to $2,000 in total'}],currency_by_safe:[],
 who_signs:'One wallet that controls every Safe in the message signs, including a Safe not created yet. Your agent’s own wallet never counts.',
 check_code_parts:{plan_digest:'0x'+'d'.repeat(64),plan_expires_at:4102444800,proposal_id:'p-42',mandate_keccak:'0x'+'e'.repeat(64),check_code:'0xabc',
  safes:[{network:'base',chain_id:8453,address:SAFE,not_created_yet:false},{network:'hyperevm',chain_id:999,address:SAFE,not_created_yet:true,owners:[OWNER],threshold:1}]},
 plan:{digest:'0x'+'d'.repeat(64),status:'awaiting_approval',approved:false,expires_at:4102444800,note:'',networks:[{chain:'hyperevm',name:'HyperEVM',lines:[{id:'g',kind:'gas_route',words:'Up to 0.002 ETH for gas on HyperEVM.'}]}]},
 proposal_id:'p-42',limits_version:2,confirm:'ref-1',expires_at:4102444800,valid_for_s:900,...over});
const reply=(body:unknown,status=200)=>new Response(JSON.stringify(body),{status});
const calls=(f:ReturnType<typeof vi.fn>,path:string)=>f.mock.calls.filter(([u])=>u===path) as unknown as [string,RequestInit][];
const Q='/api/onboarding/setup-approval/question',A='/api/onboarding/setup-approval/approve';
const settle=async()=>{for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});};
const text=()=>JSON.stringify(view!.toJSON());
const button=(label:string)=>view!.root.findAllByType('button').find(b=>b.children.join('')===label);
async function mount(f:ReturnType<typeof vi.fn>,handlers:{onApproved?:()=>void;onPartial?:()=>void}={}){
 vi.stubGlobal('fetch',f);
 await act(async()=>{view=create(<SetupApprovalOne onApproved={handlers.onApproved??vi.fn()} onPartial={handlers.onPartial??vi.fn()} fallback={<p>two steps</p>}/>);});
 await settle();
}

it('asks the one question and shows the plan, every limits row above the sign button, the wallets and the check code',async()=>{
 const f=vi.fn(async()=>reply(question()));await mount(f);
 const [,init]=calls(f,Q)[0];expect(init.method).toBe('POST');expect(init.body).toBe('{}');
 const t=text();
 expect(t).toContain('Up to 0.002 ETH for gas on HyperEVM.');
 expect(t).toContain('Limits v2: unchanged, adding your HyperEVM Safe, counted in US dollars');
 for(const s of ['Per trade','Up to $500','Each day','Up to $2,000 in total'])expect(t).toContain(s);
 // Rows come before the sign button in the page order.
 expect(t.indexOf('Up to $2,000 in total')).toBeLessThan(t.indexOf('Sign and approve'));
 expect(t).toContain('not created yet');expect(t).toContain(OWNER);expect(t).toContain('Its owner: ');
 expect(t).toContain('0xabc');expect(t).toContain('p-42');
 expect(t).not.toContain('two steps');
});

it('signs the message byte for byte and sends it with the reference; approved continues',async()=>{
 sign.mockResolvedValue('0x'+'9'.repeat(130));
 const onApproved=vi.fn();
 const f=vi.fn(async(u:string)=>u===Q?reply(question()):reply({status:'approved',owner_sentence:'Your spending plan is approved and your limits are active.',signed_by:OWNER,limits:{},plan:{},next:''}));
 await mount(f,{onApproved});
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(sign).toHaveBeenCalledWith({message:MESSAGE});
 expect(JSON.parse(String(calls(f,A)[0][1].body))).toEqual({confirm:'ref-1',signature:'0x'+'9'.repeat(130)});
 expect(text()).toContain('Your spending plan is approved and your limits are active.');
 expect(onApproved).toHaveBeenCalledTimes(1);
});

it('limits active but plan not approved: says so and hands over to the plan step',async()=>{
 sign.mockResolvedValue('0x'+'9'.repeat(130));const onPartial=vi.fn();
 const SENT='Your limits are active. The spending plan wasn’t approved: it ran out of time. Sign the spending plan on its own to continue.';
 const f=vi.fn(async(u:string)=>u===Q?reply(question()):reply({status:'limits_active_plan_not_approved',owner_sentence:SENT,signed_by:OWNER,limits:{},next:{tool:'present_funding_plan_for_signing',args:{}}}));
 await mount(f,{onPartial});
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(text()).toContain(SENT);expect(onPartial).toHaveBeenCalledTimes(1);
});

it('two_signatures shows the existing two steps instead',async()=>{
 const f=vi.fn(async()=>reply({error:'This spending plan and these limits don’t fit in one short message to sign, so they are signed one after the other. Nothing was changed.',code:'combined_too_long',two_signatures:true},409));
 await mount(f);
 expect(text()).toContain('two steps');expect(button('Sign and approve')).toBeUndefined();
});

it('a refused signature shows Orbit’s sentence and lets the owner sign again',async()=>{
 sign.mockResolvedValue('0x'+'9'.repeat(130));
 const NO='That signature isn’t from a wallet that controls these Safes, or it was made for a different message. Nothing was changed.';
 const f=vi.fn(async(u:string)=>u===Q?reply(question()):reply({error:NO,code:'owner_signature_invalid',two_signatures:false},403));
 await mount(f);
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(text()).toContain(NO);expect(button('Sign and approve')).toBeDefined();
});

it('a changed or expired question is asked again, never re-sent',async()=>{
 sign.mockResolvedValue('0x'+'9'.repeat(130));
 const CH='The spending plan changed or ran out of time since you were asked, so nothing was changed. Ask again for a fresh approval.';
 let q=0;const f=vi.fn(async(u:string)=>u===Q?reply(question({confirm:`ref-${++q}`})):reply({error:CH,code:'confirmation_changed',two_signatures:false},409));
 await mount(f);
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(text()).toContain(CH);
 expect(calls(f,Q).length).toBe(2);
 expect(calls(f,A).length).toBe(1);
});

it('a cancel in the wallet sends nothing',async()=>{
 sign.mockRejectedValue(Object.assign(new Error('User rejected the request.'),{name:'UserRejectedRequestError'}));
 const f=vi.fn(async()=>reply(question()));await mount(f);
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(calls(f,A)).toHaveLength(0);expect(text()).toContain('You cancelled in your wallet. Nothing was signed.');
});

it('another refusal of the question shows its sentence and the two steps',async()=>{
 const NO='Orbit couldn’t check who controls this Safe right now. Nothing was changed. Try again in a moment.';
 const f=vi.fn(async()=>reply({error:NO,code:'owners_unreadable',two_signatures:false},409));
 await mount(f);
 expect(text()).toContain(NO);expect(text()).toContain('two steps');
});

it('never offers to sign when the limits rows are missing',async()=>{
 const f=vi.fn(async()=>reply(question({mandate:[]})));await mount(f);
 expect(button('Sign and approve')).toBeUndefined();expect(text()).toContain('two steps');
});

it('names how many of a new wallet’s owners must approve',async()=>{
 const two=question();(two.check_code_parts.safes[1] as {owners:string[];threshold:number}).owners=[OWNER,'0x'+'b'.repeat(40),'0x'+'c'.repeat(40)];(two.check_code_parts.safes[1] as {threshold:number}).threshold=2;
 const f=vi.fn(async()=>reply(two));await mount(f);
 expect(text()).toContain('Needs 2 of 3 to approve: ');
});

// A wallet that can't sign the message (a contract wallet, for example) can approve in two steps.
it('when the wallet can’t sign, offers the two steps instead',async()=>{
 sign.mockRejectedValue(new Error('Method not supported'));
 const f=vi.fn(async()=>reply(question()));await mount(f);
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(text()).toContain('Your wallet didn’t sign. Nothing was changed; try again.');
 const two=button('Approve in two steps instead');expect(two).toBeDefined();
 await act(async()=>{two!.props.onClick();});await settle();
 expect(text()).toContain('two steps');expect(button('Sign and approve')).toBeUndefined();
 expect(calls(f,A)).toHaveLength(0);
});
it('a cancel in the wallet doesn’t offer the two steps',async()=>{
 sign.mockRejectedValue(new Error('User rejected the request.'));
 const f=vi.fn(async()=>reply(question()));await mount(f);
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(button('Approve in two steps instead')).toBeUndefined();
});
it('a question that ran out of time is asked again before anything is signed',async()=>{
 let n=0;const f=vi.fn(async()=>reply(question(++n===1?{expires_at:1}:{confirm:'ref-2'})));await mount(f);
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(sign).not.toHaveBeenCalled();expect(calls(f,A)).toHaveLength(0);expect(calls(f,Q)).toHaveLength(2);
 expect(text()).toContain('This approval ran out of time, so Orbit prepared a fresh one. Check it, then sign.');
 expect(button('Sign and approve')).toBeDefined();
});
it('a second click while signing does nothing',async()=>{
 let release:(v:string)=>void=()=>{};sign.mockReturnValue(new Promise<string>(r=>{release=r;}));
 const f=vi.fn(async(u:string)=>u===Q?reply(question()):reply({status:'approved',owner_sentence:'Done.',signed_by:OWNER,limits:{},plan:{},next:''}));await mount(f);
 const b=button('Sign and approve')!;
 await act(async()=>{b.props.onClick();});
 expect(button('Check your wallet…')!.props.disabled).toBe(true);
 await act(async()=>{release('0x'+'9'.repeat(130));});await settle();
 expect(sign).toHaveBeenCalledTimes(1);expect(calls(f,A)).toHaveLength(1);
});

it('with no wallet connected, opens the wallet connection instead of failing',async()=>{
 conn.connected=false;
 try{
  const f=vi.fn(async()=>reply(question()));await mount(f);
  await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
  expect(conn.open).toHaveBeenCalledTimes(1);expect(sign).not.toHaveBeenCalled();
  expect(text()).toContain('Connect your wallet, then sign.');
  expect(button('Approve in two steps instead')).toBeUndefined();
 }finally{conn.connected=true;}
});

// A refusal that can't change falls back to the two steps, also when an older answer omits the flag.
it.each(['no_common_owner','predicted_safe_owners_differ','predicted_from_earlier_install','limits_currency_unreadable'])('a %s refusal opens the two steps instead of the same button',async code=>{
 sign.mockResolvedValue('0x'+'9'.repeat(130));
 const f=vi.fn(async(u:string)=>u===Q?reply(question()):reply({error:'These are signed one after the other. Nothing was changed.',code},409));
 await mount(f);
 await act(async()=>{button('Sign and approve')!.props.onClick();});await settle();
 expect(text()).toContain('two steps');expect(button('Sign and approve')).toBeUndefined();
});

it('calls out a key of the new wallet that is not the connected wallet, and says nothing when it is',async()=>{
 const f=vi.fn(async()=>reply(question()));await mount(f);
 expect(text()).toContain('Not the wallet connected here: ');
 expect(text()).toContain('. Continue only if you added this key.');
 expect(view!.root.findAll(n=>n.type==='p'&&n.props['data-other-keys']==='')).toHaveLength(1);
 // Under the list of keys, before the sign button.
 expect(text().indexOf('Its owner: ')).toBeLessThan(text().indexOf('Not the wallet connected here'));
 expect(text().indexOf('Not the wallet connected here')).toBeLessThan(text().indexOf('Sign and approve'));
 await act(async()=>view!.unmount());
 const mine='0x'+'1'.repeat(40);
 const q=question();(q.check_code_parts as {safes:{owners?:string[]}[]}).safes[1].owners=[mine];
 const g=vi.fn(async()=>reply(q));await mount(g);
 expect(text()).not.toContain('Not the wallet connected here');
});

// A wallet that already exists is shown with the approval keys Orbit has on record for it, the same keys the message names,
// with the same note for a key that is not the connected wallet; without a record it is shown without keys, as before.
it('shows a created wallet’s recorded keys and calls out the one that is not the connected wallet',async()=>{
 const mine='0x'+'1'.repeat(40);
 const q=question({who_signs:'One wallet that controls every Safe in the message signs. Your agent’s own wallet never counts.'});
 (q.check_code_parts as {safes:unknown[]}).safes=[{network:'base',chain_id:8453,address:SAFE,not_created_yet:false,owners:[mine,OWNER],threshold:1}];
 const f=vi.fn(async()=>reply(q));await mount(f);
 const t=text();
 expect(t).toContain('Needs 1 of 2 to approve: ');expect(t).toContain(OWNER);
 expect(t).not.toContain(', not created yet"');expect(t).not.toContain('A wallet not created yet is covered');
 expect(t).toContain('Not the wallet connected here: ');expect(t).toContain('. Continue only if you added this key.');
 expect(view!.root.findAll(n=>n.type==='p'&&n.props['data-other-keys']==='')).toHaveLength(1);
 expect(t.indexOf('Needs 1 of 2 to approve: ')).toBeLessThan(t.indexOf('Not the wallet connected here'));
 expect(t).toContain('One wallet that controls every Safe in the message signs. Your agent’s own wallet never counts.');
 await act(async()=>view!.unmount());
 const none=question();(none.check_code_parts as {safes:unknown[]}).safes=[{network:'base',chain_id:8453,address:SAFE,not_created_yet:false}];
 const g=vi.fn(async()=>reply(none));await mount(g);
 expect(text()).not.toContain('Needs ');expect(text()).not.toContain('Its owner: ');expect(text()).not.toContain('Not the wallet connected here');
});

it('shows one row with the addresses of a network the approval first covers, never a path',async()=>{
 const f=vi.fn(async()=>reply(question({connections:{shown:[{network:'HyperEVM',chain_id:999,addresses:['https://rpc.one.invalid','http://rpc.two.invalid:8545 (not encrypted)'],line:'Connections on HyperEVM: https://rpc.one.invalid, http://rpc.two.invalid:8545 (not encrypted)'}],not_shown:[]}})));await mount(f);
 const t=text();
 expect(t).toContain('Connections on HyperEVM');expect(t).toContain('https://rpc.one.invalid, http://rpc.two.invalid:8545 (not encrypted)');
 expect(view!.root.findAll(n=>n.props['data-connections-rows']!==undefined)).toHaveLength(1);
 expect(t.indexOf('rpc.one.invalid')).toBeLessThan(t.indexOf('Sign and approve'));
});

it('shows no connections row when the approval covers no new network',async()=>{
 const f=vi.fn(async()=>reply(question()));await mount(f);
 expect(text()).not.toContain('Connections on');
});
