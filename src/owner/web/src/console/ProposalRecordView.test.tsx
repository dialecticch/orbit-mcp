import {afterEach,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {ProposalRecordView,proposalBelongsToScope} from './ProposalRecordView';
import {getProposal,type Proposal} from '../api';
import {MandateFields,type Field} from './MandatePanel';
vi.mock('../components/SignCeremony',()=>({SignCeremony:()=> <span>Actual signing component slot</span>}));
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const p:Proposal={id:'gp_saved',machine:'__global__',mandate_toml:'',diff_json:'{}',created_unix:1,expires_unix:2000000000,status:'pending',origin:'owner_console',scope_matches:true,
 scope:[{safe:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe_address:scope.address,module:'0x'+'2'.repeat(40)}],rows:[{label:'Per-action cap',value:'1000'}]};
afterEach(()=>vi.unstubAllGlobals());
it('matches a captured global proposal to its actual Safe, never the current machine label alone',()=>{
 expect(proposalBelongsToScope(p,scope)).toBe(true);
 for(const bad of [{...scope,safe:'another'},{...scope,chainId:1},{...scope,address:'0x'+'3'.repeat(40)}])expect(proposalBelongsToScope(p,bad)).toBe(false);
 expect(proposalBelongsToScope({...p,scope:null,machine:scope.safe},scope)).toBe(false);
});
it('terminal and changed-scope records remain readable without a signing surface',()=>{
 for(const status of ['activated','rejected','expired','superseded','activation_conflict']){
  const html=renderToStaticMarkup(<ProposalRecordView proposal={{...p,status}} wcConfigured={false} onBusy={()=>{}} onRefresh={()=>{}}/>);
  expect(html).toContain(({activated:'Active',expired:'Expired',superseded:'Replaced'} as Record<string,string>)[status]??status.replace(/_/g,' '));expect(html).not.toContain('Actual signing component slot');expect(html).toContain('Reviewed mandate');
 }
 const html=renderToStaticMarkup(<ProposalRecordView proposal={{...p,scope_matches:false}} wcConfigured={false} onBusy={()=>{}} onRefresh={()=>{}}/>);
 expect(html).toContain('configured scope changed');expect(html).not.toContain('Actual signing component slot');
});
it('opens one exact durable record with no-store auth and no write request',async()=>{
 const fetch=vi.fn(async()=>new Response(JSON.stringify({proposal:p}),{status:200}));vi.stubGlobal('fetch',fetch);
 expect((await getProposal(p.id)).proposal.id).toBe(p.id);
 const [url,options]=fetch.mock.calls[0] as unknown as [string,RequestInit];
 expect(url).toBe('/api/proposals/gp_saved');expect(options.cache).toBe('no-store');expect(options.headers).toHaveProperty('Authorization');expect(options.method??'GET').toBe('GET');
});
it('renders approved field names, current values and draft markers with help collapsed',()=>{
 const field:Field={field:'global.caps.per_tx',question:'Per action',accepts:'decimal',baseline:'1000',rationale:'Limit exposure.',decided:true};
 const html=renderToStaticMarkup(<MandateFields fields={[field]} values={{[field.field]:'500'}} busy={false} onChange={()=>{}}/>);
 expect(html).toContain('Most per action');expect(html).toContain('1000');
 // An edit nobody proposed yet says so.
 expect(html).toContain('Not proposed yet · 500');expect(html).not.toContain('Awaiting your signature');expect(html).not.toContain('Change: 500');expect(html).toContain('About Most per action');expect(html).not.toContain('role="tooltip"');
});

it('keeps unset loss fields quiet while showing actual additions and removals',()=>{
 const field:Field={field:'global.circuit_breaker.max_window_loss_bps_of_nav',question:'Loss cap',accepts:'number',baseline:null,rationale:'Limit loss.',decided:false};
 const show=(baseline:string|null,value?:string)=>renderToStaticMarkup(<MandateFields fields={[{...field,baseline}]} values={value===undefined?{}:{[field.field]:value}} busy={false} onChange={()=>{}}/>);
 expect(show(null,'')).not.toContain('Not proposed yet');expect(show(null)).not.toContain('Not proposed yet');
 expect(show(null,'50')).toContain('Not proposed yet · 50');
 // Clearing a cap does not read "No limit" (a statement about what you allow): nobody has proposed it yet.
 expect(show('50','')).toContain('Not proposed yet · no limit');
 expect(show('50','')).not.toContain('No limit');
});

// After the owner signs here, the header says Active at once; it doesn't keep "Awaiting your signature" until a manual refresh.
it('reads Active as soon as the signature activates the limits',async()=>{
 const {headlineFor}=await import('./ProposalRecordView');
 expect(headlineFor('pending',false)).toBe('Awaiting your signature');
 expect(headlineFor('pending',true)).toBe('Active');
 expect(headlineFor('activated',false)).toBe('Active');
});
