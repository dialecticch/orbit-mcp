import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {consoleCall,consoleCallRaw,getReviewedBatchStatus} from '../api';
import {BatchPanel} from './BatchPanel';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),consoleCallRaw:vi.fn(),getReviewedBatchStatus:vi.fn(async()=>({}))}));

// The configuration-only review (the batch panel embedded in setup) is prepared on arrival and shows plain
// grouped changes and the same approval actions, with no raw evidence ("caps:", "tx_builder_json").
const safe='0x'+'1'.repeat(40);
const id={safe:'op-safe',expected_safe:safe,expected_chain_id:10,safe_tx_hash:'0x'+'a'.repeat(64)};
const tx={version:'1.0',transactions:[]};
const module='0x'+'2'.repeat(40);
const body={reviewed_batch:id,tx_builder_json:tx,installs_root:false,nothing_to_root:true,calls:[{sig:'enableModule(address)'}],sim:'verified: ok',
 review:{section:'Recipients',rows:[{label:'Recipient',value:safe}],caps_source:'manifest caps'},
 effect_review:{packages:[{id:'dialectic/starter-kit',name:'Starter kit',version:'1.0.0'}],calls:[{to:id.expected_safe,sig:'enableModule(address)',args:[module],summary:'Turn on Orbit for your wallet'}],permissions:[],operator:safe,guardian:safe,module}};
let view:ReactTestRenderer|undefined;
// The page's own session storage, explicit: Node 22 (CI) has no global sessionStorage, and the panel then
// treats a proposal attempt as unknown and prepares nothing.
const data=new Map<string,string>();
beforeEach(()=>{data.clear();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>data.get(k)??null,setItem:(k:string,v:string)=>{data.set(k,v);},removeItem:(k:string)=>{data.delete(k);},clear:()=>data.clear()});});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();vi.unstubAllGlobals();});
async function mount(transport:'owner_export'|'safe_service'){
 vi.mocked(consoleCall).mockResolvedValue({batch_prerequisites:{chain:'optimism',machine:'op-safe',safe_address:safe,can_generate:true,proposal_transport:transport,configuration_only:true}} as never);
 vi.mocked(consoleCallRaw).mockResolvedValue({text:JSON.stringify({...body,tx_builder_json:tx}),body} as never);
 await act(async()=>{view=create(<BatchPanel safe="op-safe" embedded/>);});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 return {text:JSON.stringify(view!.toJSON()),buttons:view!.root.findAllByType('button').map(b=>b.children.join(''))};
}
describe('configuration-only review',()=>{
 it('prepares on arrival and offers the same download as every other review',async()=>{
  const {text,buttons}=await mount('owner_export');
  expect(consoleCallRaw).toHaveBeenCalledExactlyOnceWith('generate_onboarding_batch',{safe:'op-safe'});
  expect(buttons).toContain('Download for your Safe app');
  for(const gone of ['Review setup batch','Download wallet batch','Generate the batch','Refresh review'])expect(buttons).not.toContain(gone);
  for(const raw of ['caps:','tx_builder_json','manifest caps','verified: ok','enableModule(address)'])expect(text).not.toContain(raw);
  expect(text).toContain('Turn on Orbit for your wallet');
 });
 it('sends to the Safe service with the same labels on a Safe-service route',async()=>{
  const {buttons}=await mount('safe_service');
  expect(buttons).toContain('Send to your wallet for approval');
  expect(buttons).toContain('Download for your Safe app instead');
  expect(buttons).not.toContain('Propose to the Safe app');
 });
 it('says a refused proposal in owner words, never the service’s reason or result (rc.3 review 1, Minor 3)',async()=>{
  await mount('safe_service');
  vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'refused',reason_code:'refused',owner_summary:'Safe’s service didn’t accept this change. Nothing was queued.',export_allowed:true,safe_tx_hash:'0x'+'b'.repeat(64),why:'tx-service 422: nonce too low',detail:{status:422,body:'raw'}} as never);
  await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')==='Send to your wallet for approval')!.props.onClick();});
  const text=JSON.stringify(view!.toJSON());
  expect(text).toContain('Safe’s service didn’t accept this change. Nothing was queued.');
  for(const raw of ['nonce too low','422','Reason','Result'])expect(text).not.toContain(raw);
 });
 // No transaction hash in the main view of the page; the console keeps it in its collapsed section.
 it('keeps the proposal hash in the collapsed section on the console',async()=>{
  vi.mocked(consoleCall).mockResolvedValue({batch_prerequisites:{chain:'optimism',machine:'op-safe',safe_address:safe,can_generate:true,proposal_transport:'safe_service',configuration_only:true}} as never);
  vi.mocked(consoleCallRaw).mockResolvedValue({text:JSON.stringify(body),body} as never);
  await act(async()=>{view=create(<BatchPanel safe="op-safe"/>);});
  for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
  await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')==='Generate the batch')!.props.onClick();});
  const hash='0x'+'c'.repeat(64);
  vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'proposed',reason_code:'proposed',owner_summary:'Your change is waiting in your Safe app for you to approve.',export_allowed:false,safe_tx_hash:hash} as never);
  await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')==='Propose to the Safe app')!.props.onClick();});
  const proposal=view!.root.find(n=>n.props['data-batch-proposal']!==undefined);
  expect(proposal.findAllByType('details')).toHaveLength(0);
  const technical=view!.root.findAllByType('details');
  expect(technical).toHaveLength(1);
  expect(technical[0].props.open).toBeFalsy();
  // Shown exactly once in the whole page, and that once is inside the collapsed section.
  expect(JSON.stringify(view!.toJSON()).split(hash).length-1).toBe(1);
  expect(technical[0].findAll(n=>n.children.some(c=>c===hash))).not.toHaveLength(0);
 });
 // The page reads the engine's contract: it shows owner_summary, and offers the file only when export_allowed
 // says nothing can be pending; a change waiting at this nonce is never imported.
 it('offers the download only when the result allows export, and shows owner_summary',async()=>{
  const cases:[string,string,boolean][]=[
   ['queue_occupied','Another change is already waiting in your Safe app. Approve or reject it first.',false],
   ['stale_nonce','Your Safe has moved on, so this change can no longer go through. Prepare it again if you still want it.',false],
   ['proposer_missing','Orbit isn’t approved to send changes to your Safe app yet.',true],
  ];
  for(const [code,summary,exportAllowed] of cases){
   await mount('safe_service');
   vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'refused',reason_code:code,owner_summary:summary,export_allowed:exportAllowed} as never);
   await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')==='Send to your wallet for approval')!.props.onClick();});
   const text=JSON.stringify(view!.toJSON());
   const buttons=view!.root.findAllByType('button').map(b=>b.children.join(''));
   expect(text,code).toContain(summary);
   expect(buttons.includes('Download for your Safe app instead'),code).toBe(exportAllowed);
   await act(async()=>view?.unmount());view=undefined;data.clear();
  }
 });
 // After a reload the engine's last answer still rules.
 it('keeps the file hidden after a reload while an attempt may be pending',async()=>{
  vi.mocked(getReviewedBatchStatus).mockResolvedValueOnce({safe_tx_hash:id.safe_tx_hash,proposal_answer:{outcome:'refused',reason_code:'queue_occupied',owner_summary:'Another change is already waiting in your Safe app. Approve or reject it first.',export_allowed:false,file_blocked:true}} as never);
  vi.mocked(consoleCall).mockResolvedValue({batch_prerequisites:{chain:'optimism',machine:'op-safe',safe_address:safe,can_generate:true,proposal_transport:'safe_service',configuration_only:true}} as never);
  vi.mocked(consoleCallRaw).mockResolvedValue({text:JSON.stringify({...body,tx_builder_json:tx}),body} as never);
  await act(async()=>{view=create(<BatchPanel safe="op-safe" embedded/>);});
  for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
  const text=JSON.stringify(view!.toJSON());
  expect(text).toContain('Another change is already waiting in your Safe app.');
  expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).not.toContain('Download for your Safe app instead');
 });
 it('never lets a stale saved refusal hide the file',async()=>{
  vi.mocked(getReviewedBatchStatus).mockResolvedValueOnce({safe_tx_hash:id.safe_tx_hash,proposal_answer:{outcome:'refused',reason_code:'queue_occupied',owner_summary:'Another change is already waiting in your Safe app. Approve or reject it first.',export_allowed:false,file_blocked:false}} as never);
  vi.mocked(consoleCall).mockResolvedValue({batch_prerequisites:{chain:'optimism',machine:'op-safe',safe_address:safe,can_generate:true,proposal_transport:'safe_service',configuration_only:true}} as never);
  vi.mocked(consoleCallRaw).mockResolvedValue({text:JSON.stringify({...body,tx_builder_json:tx}),body} as never);
  await act(async()=>{view=create(<BatchPanel safe="op-safe" embedded/>);});
  for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
  expect(JSON.stringify(view!.toJSON())).toContain('Another change is already waiting in your Safe app.');
  expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).toContain('Download for your Safe app instead');
 });
 // An unknown send can be checked again; the answer replaces it.
 it('checks an unknown send again with the SAVED hash and shows the engine’s answer',async()=>{
  const saved='0x'+'d'.repeat(64);
  data.set('makinax:onboarding-proposal:optimism:'+safe.toLowerCase(),JSON.stringify({outcome:'unknown',safe_tx_hash:saved}));
  await mount('safe_service');
  vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'proposed',reason_code:'already_proposed',owner_summary:'Your change is waiting in your Safe app for you to approve.',export_allowed:false} as never);
  const button=view!.root.findAllByType('button').find(b=>b.children.join('')==='Check and finish sending');
  expect(button).toBeDefined();
  await act(async()=>{await button!.props.onClick();});
  expect(vi.mocked(consoleCall).mock.calls[vi.mocked(consoleCall).mock.calls.length-1]).toEqual(['propose_reviewed_batch',{safe:'op-safe',safe_tx_hash:saved}]);
  expect(JSON.stringify(view!.toJSON())).toContain('Your change is waiting in your Safe app for you to approve.');
 });
 it('does not recheck an unknown send without its saved hash',async()=>{
  data.set('makinax:onboarding-proposal:optimism:'+safe.toLowerCase(),JSON.stringify({outcome:'unknown'}));
  await mount('safe_service');
  const before=vi.mocked(consoleCall).mock.calls.length;
  const button=view!.root.findAllByType('button').find(b=>b.children.join('')==='Check and finish sending');
  await act(async()=>{await button!.props.onClick();});
  expect(vi.mocked(consoleCall).mock.calls.length).toBe(before);
  expect(JSON.stringify(view!.toJSON())).toContain('That step did not complete.');
 });
 // The send names the exact reviewed change by its hash.
 it('sends the reviewed change on screen by its hash',async()=>{
  await mount('safe_service');
  vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'proposed',owner_summary:'Your change is waiting in your Safe app for you to approve.',export_allowed:false} as never);
  await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')==='Send to your wallet for approval')!.props.onClick();});
  expect(vi.mocked(consoleCall).mock.calls[vi.mocked(consoleCall).mock.calls.length-1]).toEqual(['propose_reviewed_batch',{safe:'op-safe',safe_tx_hash:id.safe_tx_hash}]);
  expect(JSON.parse(data.get('makinax:onboarding-proposal:optimism:'+safe.toLowerCase())!).safe_tx_hash).toBe(id.safe_tx_hash);
 });
 it('says an earlier change must go first on wait, not that nothing was submitted',async()=>{
  await mount('safe_service');
  vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'wait',reason_code:'earlier_change_waiting',owner_summary:'An earlier change for this Safe must be approved or rejected first.',export_allowed:false} as never);
  await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')==='Send to your wallet for approval')!.props.onClick();});
  const text=JSON.stringify(view!.toJSON());
  expect(text).toContain('An earlier change for this Safe must be approved or rejected first.');
  expect(text).not.toContain('was not submitted');
  expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).not.toContain('Download for your Safe app instead');
 });
 it('shows on the Owner approvals page what the batch leaves out, in owner words (rc.3 review 3, Important 1)',async()=>{
  const omittedBody={...body,reviewed_batch:undefined,omitted:['guardian_authorized: guardian_address not configured — addGuardian OMITTED. The batch installs no guardian, so nothing can pause this module.'],
   requirements_dropped:[{label:'guardian_authorized',reason:'not_configured',code:'guardian_not_configured',detail:'raw planner prose',remedy:'orbit-mcp keystore-create --role guardian'}]};
  vi.mocked(consoleCall).mockResolvedValue({batch_prerequisites:{chain:'optimism',machine:'op-safe',safe_address:safe,can_generate:true,proposal_transport:'owner_export'}} as never);
  vi.mocked(consoleCallRaw).mockResolvedValue({text:JSON.stringify(omittedBody),body:omittedBody} as never);
  await act(async()=>{view=create(<BatchPanel safe="op-safe"/>);});
  for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
  await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('').startsWith('Generate'))!.props.onClick();});
  const text=JSON.stringify(view!.toJSON());
  expect(text).toContain('No protection wallet is included, so nothing can pause your agent automatically. You can add one later; it needs another signature from you.');
  for(const raw of ['OMITTED','raw planner prose','keystore-create','guardian_address'])expect(text).not.toContain(raw);
 });
});
