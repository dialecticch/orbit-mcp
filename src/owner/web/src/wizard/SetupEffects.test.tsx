import {renderToStaticMarkup} from 'react-dom/server';
import {expect,it} from 'vitest';
import {SetupEffects,hasDroppedRequirements} from './SetupEffects';
import type {SetupArtifact} from './setupIntegration';

const identity={safe:'base-safe',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:8453,safe_tx_hash:'0x'+'2'.repeat(64)};
const artifact:SetupArtifact={identity,json:'unchanged transaction',body:{reviewed_batch:identity,tx_builder_json:{},effect_review:{packages:[{id:'curator/example',name:'Example',version:'1'}],calls:[{to:'0x'+'3'.repeat(40),sig:'setMaxSwapLossBps(uint256)',args:['50'],summary:'Set swap loss limit'}],permissions:[],operator:null,guardian:null,module:'0x'+'3'.repeat(40)}}};
it('keeps meaningful changes and destinations readable without nested disclosure drawers',()=>{
 const before=JSON.stringify(artifact),html=renderToStaticMarkup(<SetupEffects artifact={artifact} exportMode/>);
 for(const text of ['Base','Example','0.5%','Loss limits','Safe Transaction Builder'])expect(html).toContain(text);
 expect(html).not.toContain('<details');expect(html).not.toContain('Not included');
 expect(JSON.stringify(artifact)).toBe(before);
});
it('does not hide omitted requirements or leave older approvals without their call review',()=>{
 const legacy={...artifact,body:{...artifact.body,effect_review:undefined,calls:[{recipient:'test-recipient',amount:'12 USDC'}],omitted:['Optional feed unavailable'],requirements_dropped:['Unapproved recipient']}};
 const html=renderToStaticMarkup(<SetupEffects artifact={legacy} exportMode/>);
 for(const text of ['test-recipient','12 USDC','Not included in this approval','Some setup isn’t included in this approval. Ask your agent before approving.'])expect(html).toContain(text);
 // The tool's own notes stay with the agent.
 for(const raw of ['Optional feed unavailable','Unapproved recipient'])expect(html).not.toContain(raw);
 expect(hasDroppedRequirements(legacy)).toBe(true);
});
it('does not describe a deduplicated requirement as missing',()=>{
 const deduplicated={...artifact,body:{...artifact.body,omitted:['declared: folded into call #2 — the batch already holds the identical call'],requirements_dropped:[]}};
 const html=renderToStaticMarkup(<SetupEffects artifact={deduplicated} exportMode/>);
 expect(html).not.toContain('Not included in this approval');
 expect(html).not.toContain('Not included');
 expect(hasDroppedRequirements(deduplicated)).toBe(false);
});
it('shows labelled feed facts without raw call signatures or duplicated arguments',()=>{
 const feed={...artifact,body:{...artifact.body,effect_review:{...artifact.body.effect_review!,calls:[{to:'0x'+'3'.repeat(40),sig:'setFeedRoute(address,address,uint256,address,uint256)',args:['token','feed','4500','0x'+'0'.repeat(40),'0'],summary:'raw internal summary'}]}}};
 const html=renderToStaticMarkup(<SetupEffects artifact={feed} exportMode/>);
 for(const value of ['Asset price feeds','Maximum price age','75 minutes'])expect(html).toContain(value);
 expect(html).not.toContain('raw internal summary');
 expect(html).not.toContain('setFeedRoute(');
});
// What the batch leaves out is said in owner words from its typed code; the guardian has its own line.
it('says the guardian is not included, in owner words, next to what is approved',()=>{
 const withGuardianOmitted={...artifact,body:{...artifact.body,omitted:['guardian_authorized: addGuardian OMITTED. raw planner prose'],requirements_dropped:[{label:'guardian_authorized',reason:'not_configured',code:'guardian_not_configured',detail:'raw detail'}]}};
 const html=renderToStaticMarkup(<SetupEffects artifact={withGuardianOmitted} exportMode/>);
 expect(html).toContain('No protection wallet is included, so nothing can pause your agent automatically. You can add one later; it needs another signature from you.');
 for(const raw of ['OMITTED','raw planner prose','raw detail'])expect(html).not.toContain(raw);
 const unknown={...artifact,body:{...artifact.body,omitted:['x'],requirements_dropped:[{label:'x',reason:'no_set_call',code:'no_set_call',detail:'raw'}]}};
 expect(renderToStaticMarkup(<SetupEffects artifact={unknown} exportMode/>)).toContain('Some setup isn’t included in this approval. Ask your agent before approving.');
});
// DIA-3421: the review says where the protection wallet is kept: this computer by default.
it('says where the protection wallet is kept, in one line next to it',()=>{
 const guardian='0x'+'4'.repeat(40);
 const withGuardian=(kept:'this_computer'|'another_device'|null|undefined)=>({...artifact,body:{...artifact.body,effect_review:{...artifact.body.effect_review!,guardian,guardian_kept:kept,calls:[{to:'0x'+'3'.repeat(40),sig:'addGuardian(address)',args:[guardian],summary:'raw'}]}}});
 const here=renderToStaticMarkup(<SetupEffects artifact={withGuardian('this_computer')} exportMode/>);
 expect(here).toContain('Kept on');expect(here).toContain('This computer');
 const elsewhere=renderToStaticMarkup(<SetupEffects artifact={withGuardian('another_device')} exportMode/>);
 expect(elsewhere).toContain('Another device');expect(elsewhere).not.toContain('This computer');
 // An older saved review says nothing rather than guess.
 expect(renderToStaticMarkup(<SetupEffects artifact={withGuardian(undefined)} exportMode/>)).not.toContain('Kept on');
});
