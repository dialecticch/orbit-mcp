import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {consoleCall,hyperliquidNoticeSeen,hyperliquidResume,hyperliquidSelfTrading} from '../api';
import {HyperliquidSigner,consentLine,pickerModel,refusalCode,signerNames,troubleFor,validSignerName,type SignerStatus} from './HyperliquidSigner';
import {PerpPermissionsPanel} from './PerpPermissionsPanel';

vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({address:undefined,isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn(),isPending:false})}));
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),consoleCall:vi.fn(),hyperliquidResume:vi.fn(),hyperliquidSelfTrading:vi.fn(),hyperliquidNoticeSeen:vi.fn()}));
const call=consoleCall as unknown as ReturnType<typeof vi.fn>;
const resume=hyperliquidResume as unknown as ReturnType<typeof vi.fn>,selfTrading=hyperliquidSelfTrading as unknown as ReturnType<typeof vi.fn>,noticeSeen=hyperliquidNoticeSeen as unknown as ReturnType<typeof vi.fn>;
beforeEach(()=>{vi.clearAllMocks();});
afterEach(()=>{vi.useRealTimers();});

const safe='0x'+'9'.repeat(40);
const owner1='0x'+'1'.repeat(40),owner2='0x'+'2'.repeat(40);
function status(over:Partial<SignerStatus>={}):SignerStatus {
 return {route:'hyperliquid_signer',safe:'hyper',safe_address:safe,chain:'hyperevm',chain_id:999,route_available:true,safe_url:'https://app.safe.global/x',import_hint:'Import the batch file in your Safe app.',default_name:'dialectic-safe',consent_second_line:"Hyperliquid attributes what it does to the Safe; the wallet never holds the Safe's funds.",
  owners:[owner1],threshold:1,hyperliquid:{source:'fresh',observed_at_ms:1,agents:[]},deregistered:[],batch:null,batch_status:'none',state:'not_registered',signers:[],summary:'No signer yet. Register an owner wallet so it can adjust leverage and margin for this Safe.',...over};
}
const batch=()=>({safe_tx_hash:'0xabc',nonce:4,signers:[{address:owner1,name:'dialectic-safe'}],items:['Register dialectic-safe as Hyperliquid signer for this Safe'],calls:['sendRawAction'],tx_builder_json:'{}',simulation:'verified on a fork',created_at_ms:1});
const flat=(r:ReactTestRenderer)=>JSON.stringify(r.toJSON());
async function mount(first:SignerStatus){call.mockResolvedValueOnce(first);let r!:ReactTestRenderer;await act(async()=>{r=create(<HyperliquidSigner safe="hyper" safeAddress={safe} chainId={999} chainLabel="HyperEVM"/>);});return r;}
const click=async(r:ReactTestRenderer,label:string)=>{const node=r.root.findAll(n=>n.type==='button'&&n.children.join('')===label)[0];expect(node,label).toBeTruthy();await act(async()=>{node.props.onClick();});};

describe('Spec 2 picker and consent models',()=>{
 it('pre-selects the sole owner of a 1-of-1 Safe and needs nothing else',()=>{
  const m=pickerModel(status(),[]);
  expect(m.sole).toBe(true);expect(m.rows[0].checked).toBe(true);expect(m.chosen).toEqual([owner1]);expect(m.canContinue).toBe(true);
 });
 it('lets several owners be chosen one or several, tags you and already-registered, and blocks a listed wallet from a new batch',()=>{
  const s=status({owners:[owner1,owner2],threshold:2,hyperliquid:{source:'fresh',agents:[{address:owner2,name:'dialectic-safe'}]}});
  const none=pickerModel(s,[],owner1);
  expect(none.sole).toBe(false);expect(none.canContinue).toBe(false);expect(none.rows[0].you).toBe(true);expect(none.rows[1].registered).toBe(true);expect(none.rows[1].disabled).toBe(true);
  const both=pickerModel(s,[owner1,owner2],owner1);
  expect(both.chosen).toEqual([owner1]);
  expect(pickerModel(status({owners:[owner1,owner2]}),[owner1,owner2]).chosen).toEqual([owner1,owner2]);
 });
 it('suffixes names, validates them, and pins the consent sentence',()=>{
  expect(signerNames('dialectic-safe',3)).toEqual(['dialectic-safe','dialectic-safe-2','dialectic-safe-3']);
  expect(validSignerName('dialectic-safe')).toBe(true);expect(validSignerName('-x')).toBe(false);expect(validSignerName('a b')).toBe(false);
  // HyperCore's real limit is 16: CoreWriter is fire-and-forget, so a longer name succeeds on the Safe and the action
  // is dropped silently.
  expect(validSignerName('dialectic-safe-signer')).toBe(false);
  expect(signerNames('dialectic-safe',9).every(validSignerName)).toBe(true);
  expect(consentLine(owner1)).toBe(`Once you approve, ${owner1} can place and close trades and change settings on this wallet's Hyperliquid account directly, without the agent's mandate limits. Anything it does is on you.`);
 });
 it('maps every refusal to one sentence and one primary',()=>{
  expect(troubleFor("That wallet isn't an owner of this Safe any more. Pick a current owner. (0x1111…1111)")).toEqual({sentence:"That wallet isn't an owner of this Safe any more. Pick a current owner.",primary:'picker',raw:'0x1111…1111'});
  expect(troubleFor("The registration couldn't be prepared. Nothing was sent. (revert)").primary).toBe('retry');
  expect(troubleFor("This wallet was a signer before and was removed; Hyperliquid can't reuse it. Pick another owner wallet. (0x2222…2222)").primary).toBe('back');
  expect(troubleFor('A signer with this name already exists. Choose another name. (dialectic-safe)').primary).toBe('back');
  expect(troubleFor("Approved on-chain, but Hyperliquid hasn't listed the signer yet. Check again in a few minutes; nothing needs to be sent twice.").primary).toBe('check');
  expect(troubleFor('boom').sentence).toBe("The registration couldn't be prepared. Nothing was sent.");
 });
});

describe('Spec 2 section states',()=>{
 it('walks not registered → picker (sole owner checked) → consent (verbatim sentence) → prepare → registering with the batch item, and never says Registered before Hyperliquid lists the wallet',async()=>{
  const r=await mount(status());
  expect(flat(r)).toContain('No signer yet. Register an owner wallet');
  await click(r,'Register a signer');
  expect(flat(r)).toContain('hl-signer-pick');expect(flat(r)).toContain('Who signs for this wallet on Hyperliquid?');
  expect(r.root.findAll(n=>n.type==='input'&&n.props.type==='radio')[0].props.checked).toBe(true);
  await click(r,'Continue');
  expect(flat(r)).toContain('hl-signer-consent');expect(flat(r)).toContain(consentLine(owner1));expect(flat(r)).toContain("Let this approval key trade your wallet's Hyperliquid account.");
  call.mockResolvedValueOnce(status({state:'registering',batch:batch(),batch_status:'awaiting_owner_execution',signers:[{address:owner1,name:'dialectic-safe',owner:true,state:'registering'}],summary:'Registering dialectic-safe. Import the batch in your Safe app and have your owners execute it; this page updates by itself.',prepared:true,consent_line:[consentLine(owner1)]}));
  await click(r,'Prepare owner approval');
  expect(call).toHaveBeenLastCalledWith('prepare_hyperliquid_signer',{safe:'hyper',expected_safe:safe,expected_chain_id:999,wallets:[owner1],name:'dialectic-safe'});
  const html=flat(r);
  expect(html).toContain('Registering dialectic-safe.');expect(html).toContain('Register dialectic-safe as Hyperliquid signer for this Safe');
  expect(html).toContain('Open your wallet');expect(html).toContain('"Download batch"');expect(html).toContain('Check again');
  expect(r.root.findAll(n=>n.type==='button'&&n.props.className==='wz-primary').map(n=>n.children.join(''))).toEqual(['Download batch']);
  expect(html).not.toMatch(/"Registered"/);
 });
 it('approved-waiting shows the waiting line with Check again and no Registered pill; registered shows the pill and Add another signer',async()=>{
  const waiting=await mount(status({state:'approved_waiting',batch:batch(),batch_status:'executed',signers:[{address:owner1,name:'dialectic-safe',owner:true,state:'approved_waiting'}],summary:'Approved. Waiting for Hyperliquid to list the signer.'}));
  expect(flat(waiting)).toContain('Approved. Waiting for Hyperliquid to list the signer.');expect(flat(waiting)).not.toContain('"registered"');expect(flat(waiting)).toContain('Check again');
  const done=await mount(status({state:'registered',hyperliquid:{source:'fresh',agents:[{address:owner1,name:'dialectic-safe'}]},signers:[{address:owner1,name:'dialectic-safe',owner:true,state:'registered'}],summary:'Registered: dialectic-safe · 0x1111…1111 (owner wallet).'}));
  const html=flat(done);
  expect(html).toContain('"data-pill":"registered"');expect(html).toContain('Registered: dialectic-safe · 0x1111…1111 (owner wallet).');expect(html).toContain('Add another signer');
  // Idempotent: opening the picker shows the listed wallet as Already registered and Continue stays disabled.
  await click(done,'Add another signer');
  expect(flat(done)).toContain('Already registered');
  expect(done.root.findAll(n=>n.type==='button'&&n.children.join('')==='Continue')[0].props.disabled).toBe(true);
 });
 it('expired offers the register action; stopped says so and offers none (#79)',async()=>{
  const e=await mount(status({state:'expired',summary:'The Hyperliquid signer registration has expired, so changes can\'t be made. Register a signer again to restore it.'}));
  expect(flat(e)).toContain('has expired');expect(flat(e)).toContain('Register a signer');
  const st=await mount(status({state:'stopped',summary:'Orbit has stopped using its Hyperliquid key here, so it makes no changes until you let it act again with your wallet.'}));
  expect(flat(st)).toContain('stopped using its Hyperliquid key');expect(flat(st)).not.toContain('Register a signer');
 });
 it('a busy read shows the busy line with Check again; a refusal shows the shared card with one primary',async()=>{
  const busy=await mount(status({state:'read_failed',hyperliquid:{source:'unavailable',agents:[]},summary:'Hyperliquid is busy right now; the signer status will update when it answers.'}));
  expect(flat(busy)).toContain('Hyperliquid is busy right now; the signer status will update when it answers.');expect(flat(busy)).toContain('Check again');
  const r=await mount(status());
  await click(r,'Register a signer');await click(r,'Continue');
  call.mockRejectedValueOnce(new Error("This wallet was a signer before and was removed; Hyperliquid can't reuse it. Pick another owner wallet. (0x1111…1111)"));
  await click(r,'Prepare owner approval');
  const html=flat(r);
  expect(html).toContain("This wallet was a signer before and was removed; Hyperliquid can't reuse it. Pick another owner wallet.");
  expect(r.root.findAll(n=>n.type==='button'&&n.props.className==='wz-primary')).toHaveLength(1);
  await click(r,'Back');
  expect(flat(r)).toContain('hl-signer-pick');
 });
 it('sits above the markets list in the Perp markets panel only for a HyperEVM Safe',()=>{
  call.mockResolvedValue(new Promise(()=>{}));
  const on=renderToStaticMarkup(<PerpPermissionsPanel safe="hyper" safeAddress={safe} chainId={999} chainLabel="HyperEVM" onPackages={()=>{}}/>);
  expect(on.indexOf('Hyperliquid signer')).toBeGreaterThan(-1);expect(on.indexOf('Hyperliquid signer')).toBeLessThan(on.indexOf('Markets your agent may trade.'));
  const off=renderToStaticMarkup(<PerpPermissionsPanel safe="base" safeAddress={safe} chainId={8453} onPackages={()=>{}}/>);
  expect(off).not.toContain('Hyperliquid signer');
 });
});

describe('DIA-3417 orders Orbit did not send',()=>{
 const check=(over:Partial<NonNullable<SignerStatus['order_check']>>={})=>({alert:null,notice:null,cant_check:null,stopped:false,self_trading:false,self_trading_words:'If Hyperliquid shows orders Orbit didn\'t send, Orbit stops using its key until you confirm you placed them.',...over});
 it('an alert offers I placed these, which asks the owner through the signed route, then reads again',async()=>{
  const r=await mount(status({state:'stopped',order_check:check({stopped:true,alert:{title:'Orders on your Hyperliquid account that Orbit didn\'t send',detail:'Orbit has stopped using its Hyperliquid key for this wallet.',count:2}})}));
  expect(flat(r)).toContain('Orders on your Hyperliquid account that Orbit didn');expect(flat(r)).not.toContain('Let Orbit use it again');
  resume.mockResolvedValueOnce({ok:true,sentence:'Done. Orbit uses its Hyperliquid key for this wallet again.'});call.mockResolvedValueOnce(status({state:'registered',order_check:check()}));
  await click(r,'I placed these');
  expect(resume).toHaveBeenCalledWith('hyper');expect(call).toHaveBeenLastCalledWith('get_hyperliquid_signer_status',expect.anything());
 });
 it('an alert lists every order it is about, beyond what the signed text holds',async()=>{
  const orders=Array.from({length:10},(_,i)=>`BTC buy 0.${i} at 1, 1 Jan 00:00 UTC`);
  const r=await mount(status({state:'stopped',order_check:check({stopped:true,alert:{title:'t',detail:'d',count:10,orders}})}));
  expect(r.root.findAll(n=>n.type==='li')).toHaveLength(10);
  expect(flat(r)).toContain('BTC buy 0.9 at 1, 1 Jan 00:00 UTC');
 });
 it('a stopped key without an alert offers Let Orbit use it again; a notice offers Got it',async()=>{
  const r=await mount(status({state:'stopped',order_check:check({stopped:true,notice:{title:'t',detail:'You said you also trade this account yourself, so Orbit kept using its key.',count:1}})}));
  const same=status({state:'stopped',order_check:check({stopped:true,notice:{title:'t',detail:'d',count:1}})});
  resume.mockResolvedValueOnce({ok:true,sentence:'Done.'});call.mockResolvedValue(same);
  await click(r,'Let Orbit use it again');expect(resume).toHaveBeenCalledWith('hyper');
  noticeSeen.mockResolvedValueOnce({ok:true,sentence:'Got it.'});
  await click(r,'Got it');expect(noticeSeen).toHaveBeenCalledWith('hyper');
 });
 it('I also trade this account myself turns on and off through one route',async()=>{
  const r=await mount(status({state:'registered',order_check:check()}));
  const box=r.root.findAll(n=>n.type==='input'&&n.props.type==='checkbox')[0];
  selfTrading.mockResolvedValue({ok:true,sentence:'ok'});call.mockResolvedValue(status());
  await act(async()=>{box.props.onChange({target:{checked:true}});});
  expect(selfTrading).toHaveBeenCalledWith('hyper',true);
 });
});

describe('DIA-3417 Q6 the switch to a separate key',()=>{
 it('shows the Settings line and prepares the one approval through the usual signer batch',async()=>{
  const op='0x'+'4'.repeat(40);
  const r=await mount(status({state:'registered',orbit_signer:op,switch:{line:'Orbit trades Hyperliquid with its main key. A separate key is safer: one approval in your wallet switches it.'}}));
  expect(flat(r)).toContain('Orbit trades Hyperliquid with its main key.');
  call.mockResolvedValueOnce(status({state:'registering',batch:batch(),switch_prepared:'Once you approve this in your wallet, Orbit uses a separate key on Hyperliquid, and its main key is removed there.'}));
  await click(r,'Switch to a separate key');
  expect(call).toHaveBeenLastCalledWith('prepare_hyperliquid_signer',expect.objectContaining({wallets:[op]}));
  expect(flat(r)).toContain('its main key is removed there');expect(flat(r)).not.toContain('Switch to a separate key');
 });
});

describe('Replace key and key expiry',()=>{
 // Orbit sends these texts; the page shows them as they arrive and holds only the button's label.
 const op='0x'+'4'.repeat(40);
 const AFTER="After that, Orbit can't set stop-loss or take-profit orders there, or change leverage or margin. Stop-losses already in place may stop working too, so replace the key before then. It takes one approval, signed the usual way for this wallet.";
 const CANT="Orbit can't set stop-loss or take-profit orders there, or change leverage or margin. Stop-losses already in place may no longer work, so check your open positions on Hyperliquid. Replacing the key takes one approval, signed the usual way for this wallet.";
 const SOON={state:'expiring_soon' as const,notice:{title:"Orbit's Hyperliquid key for this wallet expires on 3 March 2027",text:AFTER,replace:true}};
 const EXPIRED={state:'expired' as const,notice:{title:"Orbit's Hyperliquid key for this wallet has expired",text:CANT,replace:true}};
 const GONE={state:'no_longer_listed' as const,notice:{title:"Hyperliquid no longer lists Orbit's key for this wallet",text:CANT,replace:true}};
 const UNREADABLE={state:'expiry_unreadable' as const,notice:{text:"Orbit couldn't check when its Hyperliquid key for this wallet expires. It will try again. Until then, Orbit won't make changes there. If this lasts, check for an Orbit update.",replace:false}};
 const PREPARED='Once this is approved, Orbit uses a new key for this wallet on Hyperliquid, and the old one is removed there.';
 const PREPARED_NO_OLD='Once this is approved, Orbit uses a new key for this wallet on Hyperliquid.';
 const WAITING='The new key is approved. Waiting for Hyperliquid to confirm it.';
 const DONE="Orbit's new Hyperliquid key for this wallet is ready. It expires on 3 March 2027.";
 const buttons=(r:ReactTestRenderer)=>r.root.findAll(n=>n.type==='button').map(n=>n.children.join(''));
 const registered=(over:Partial<SignerStatus>={})=>status({state:'registered',orbit_signer:op,signers:[{address:op,name:'dialectic-safe',owner:false,state:'registered'}],summary:'Orbit signs for this wallet on Hyperliquid.',...over});

 it('case 1, expiring soon: title, text and one Replace key button that prepares the replacement',async()=>{
  const r=await mount(registered({key_life:SOON}));
  expect(flat(r)).toContain(SOON.notice.title);expect(flat(r)).toContain(AFTER);
  expect(buttons(r).filter(b=>b==='Replace key')).toHaveLength(1);
  call.mockResolvedValueOnce(registered({state:'registering',batch:batch(),key_life:SOON,key_replacement:{state:'prepared',text:PREPARED}}));
  await click(r,'Replace key');
  expect(call).toHaveBeenLastCalledWith('prepare_hyperliquid_signer',{safe:'hyper',expected_safe:safe,expected_chain_id:999,wallets:[op],replace:true});
 });
 it('Replace key refused because a removal of Orbit’s signer waits: the page shows Orbit’s reason',async()=>{
  const said="A removal of Orbit's signer is waiting for your approval, so Orbit won't prepare adding it again at the same time. Approve the removal in your wallet, or, if you no longer want it, ask your agent to discard it first. Nothing was prepared.";
  const r=await mount(registered({key_life:GONE}));
  call.mockRejectedValueOnce(Object.assign(new Error(said),{status:400,body:{error:said,code:-32602,data:{code:'signer_removal_pending',removal_state:'prepared'}}}));
  await click(r,'Replace key');
  expect(flat(r)).toContain(said);
  expect(flat(r)).not.toContain("The registration couldn't be prepared.");
 });
 it('case 2, approval ready: its text takes the place of the notice, with the usual batch steps',async()=>{
  const r=await mount(registered({state:'registering',batch:batch(),key_life:SOON,key_replacement:{state:'prepared',text:PREPARED}}));
  expect(flat(r)).toContain(PREPARED);expect(flat(r)).not.toContain(AFTER);expect(flat(r)).not.toContain(SOON.notice.title);
  expect(buttons(r)).toContain('Download batch');expect(buttons(r)).not.toContain('Replace key');
  const none=await mount(registered({state:'registering',batch:batch(),key_life:GONE,key_replacement:{state:'prepared',text:PREPARED_NO_OLD}}));
  expect(flat(none)).toContain(PREPARED_NO_OLD);expect(flat(none)).not.toContain('the old one is removed');
 });
 it('case 2, an old name that cannot be removed this way: the separate text stands in place of the prepared one',async()=>{
  const partial='Orbit keeps its older key listed on Hyperliquid for now.';
  const r=await mount(registered({state:'registering',batch:batch(),key_life:SOON,key_replacement:{state:'prepared',text:PREPARED},switch_partial:partial}));
  expect(flat(r)).toContain(partial);expect(flat(r)).not.toContain(PREPARED);
 });
 it('case 3, approved and waiting: its text, and the panel keeps checking',async()=>{
  vi.useFakeTimers();
  const waiting=registered({state:'approved_waiting',key_life:EXPIRED,key_replacement:{state:'waiting',text:WAITING}});
  const r=await mount(waiting);
  expect(flat(r)).toContain(WAITING);expect(flat(r)).not.toContain(CANT);expect(buttons(r)).not.toContain('Replace key');
  call.mockResolvedValueOnce(registered({key_life:{state:'working',notice:null},key_replacement:{state:'done',text:DONE}}));
  await act(async()=>{await vi.advanceTimersByTimeAsync(15_000);});
  expect(flat(r)).toContain(DONE);
 });
 it('case 4, done: the ready text and no Replace key button',async()=>{
  const r=await mount(registered({key_life:{state:'working',notice:null},key_replacement:{state:'done',text:DONE}}));
  expect(flat(r)).toContain(DONE);expect(buttons(r)).not.toContain('Replace key');expect(buttons(r)).toContain('Add another signer');
 });
 it('case 5, expired: Replace key is the one action; Register a signer and the switch are hidden',async()=>{
  const r=await mount(status({state:'expired',orbit_signer:op,key_life:EXPIRED,switch:{line:'Orbit trades Hyperliquid with its main key.'}}));
  expect(flat(r)).toContain(EXPIRED.notice.title);expect(flat(r)).toContain(CANT);
  expect(buttons(r)).toContain('Replace key');expect(buttons(r)).not.toContain('Register a signer');expect(buttons(r)).not.toContain('Switch to a separate key');
  expect(flat(r)).not.toContain('Orbit trades Hyperliquid with its main key.');
 });
 it('case 6, expiry unreadable: the text alone, no title and no Replace key',async()=>{
  const r=await mount(registered({key_life:UNREADABLE}));
  expect(flat(r)).toContain(UNREADABLE.notice.text);expect(buttons(r)).not.toContain('Replace key');expect(r.root.findAll(n=>n.props['data-key-notice']!==undefined&&n.type==='div')[0].findAll(n=>n.type==='h4')).toHaveLength(0);
 });
 it('case 7, no longer listed: title, text and Replace key; Add another signer stays',async()=>{
  const r=await mount(registered({key_life:GONE}));
  expect(flat(r)).toContain(GONE.notice.title);expect(flat(r)).toContain(CANT);
  expect(buttons(r)).toContain('Replace key');expect(buttons(r)).toContain('Add another signer');
 });
 const primaries=(r:ReactTestRenderer)=>r.root.findAll(n=>n.type==='button'&&n.props.className==='wz-primary').map(n=>n.children.join(''));
 const OLD_NONE='No signer yet. Register an owner wallet so it can adjust leverage and margin for this Safe.',OLD_EXPIRED='The signer has expired. Register a signer again.';
 it('case 7 on a wallet Orbit reads as not registered: Replace key is the one primary action, and the old summary is gone',async()=>{
  const r=await mount(status({state:'not_registered',orbit_signer:op,key_life:GONE,summary:OLD_NONE}));
  expect(primaries(r)).toEqual(['Replace key']);expect(buttons(r)).not.toContain('Register a signer');
  expect(flat(r)).toContain(GONE.notice.title);expect(flat(r)).not.toContain(OLD_NONE);
 });
 it('case 5 with the expired state: Replace key is the one primary action, and the old summary is gone',async()=>{
  const r=await mount(status({state:'expired',orbit_signer:op,key_life:EXPIRED,summary:OLD_EXPIRED}));
  expect(primaries(r)).toEqual(['Replace key']);expect(buttons(r)).not.toContain('Register a signer');
  expect(flat(r)).toContain(EXPIRED.notice.title);expect(flat(r)).not.toContain(OLD_EXPIRED);
 });
 it('the summary stays wherever it says nothing against the notice, and steps aside while a replacement waits',async()=>{
  const SUMMARY='Orbit signs for this wallet on Hyperliquid.';
  for(const life of [SOON,EXPIRED,GONE,UNREADABLE])expect(flat(await mount(registered({key_life:life}))),life.state).toContain(SUMMARY);
  expect(flat(await mount(status({state:'expired',key_life:UNREADABLE,summary:OLD_EXPIRED})))).toContain(OLD_EXPIRED);
  expect(flat(await mount(registered({state:'registering',batch:batch(),key_life:SOON,key_replacement:{state:'prepared',text:PREPARED}})))).toContain(SUMMARY);
  expect(flat(await mount(registered({key_life:{state:'working',notice:null},key_replacement:{state:'done',text:DONE}})))).toContain(SUMMARY);
  const waiting=flat(await mount(registered({state:'approved_waiting',key_life:EXPIRED,key_replacement:{state:'waiting',text:WAITING},summary:'Approved. Waiting for Hyperliquid to list the signer.'})));
  expect(waiting).toContain(WAITING);expect(waiting).not.toContain('Waiting for Hyperliquid to list the signer.');
 });
 it('no key_life, or no notice: the panel is as it was',async()=>{
  const plain=flat(await mount(registered({switch:{line:'Orbit trades Hyperliquid with its main key.'}})));
  const quiet=flat(await mount(registered({switch:{line:'Orbit trades Hyperliquid with its main key.'},key_life:{state:'working',notice:null},key_replacement:null})));
  expect(quiet).toBe(plain);expect(plain).toContain('Switch to a separate key');expect(plain).not.toContain('Replace key');
  const expired=await mount(status({state:'expired'}));
  expect(buttons(expired)).toContain('Register a signer');
 });
 it('a failed prepare: says nothing was sent, and Try again brings the notice and the button back',async()=>{
  const r=await mount(registered({key_life:EXPIRED}));
  call.mockRejectedValueOnce(new Error('upstream unavailable'));
  await click(r,'Replace key');
  expect(flat(r)).toContain('Nothing was sent.');expect(flat(r)).not.toContain('upstream unavailable"');
  await click(r,'Try again');
  expect(flat(r)).toContain(CANT);expect(buttons(r)).toContain('Replace key');
 });
});

it('Replace key shows Orbit’s own words when a removal of its signer waits, not the generic line',()=>{
 const said="A removal of Orbit's signer is waiting for your approval, so Orbit won't prepare adding it again at the same time. Approve the removal in your wallet, or, if you no longer want it, ask your agent to discard it first. Nothing was prepared.";
 const e=Object.assign(new Error(said),{status:400,body:{error:said,code:-32602,data:{code:'signer_removal_pending',removal_state:'prepared'}}});
 expect(refusalCode(e)).toBe('signer_removal_pending');
 expect(troubleFor(said,refusalCode(e))).toEqual({sentence:said,primary:'retry',raw:null});
 // Without the code, as before: the generic line.
 expect(troubleFor(said).sentence).toBe("The registration couldn't be prepared. Nothing was sent.");
 expect(refusalCode(new Error('x'))).toBeNull();
});
