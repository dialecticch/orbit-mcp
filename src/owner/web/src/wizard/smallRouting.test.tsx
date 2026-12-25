import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {renderToStaticMarkup} from 'react-dom/server';
import {SigningCard} from './Signing';
import {limitsWhy,LIMITS_WHY_DEFAULT} from './Wizard';
const src=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');

// The limits step does not wait with no form when Orbit served no mandate_why.
describe('the limits form shows whenever the owner still has to answer',()=>{
 it('falls back to a plain reason when answers are needed',()=>{
  expect(limitsWhy({mandate_why:'Served.'} as never)).toBe('Served.');
  expect(limitsWhy({mandate:{required:true,drafted:false,pending_proposal:false,answers_needed:true}} as never)).toBe(LIMITS_WHY_DEFAULT);
  expect(limitsWhy({mandate:{required:true,drafted:true,pending_proposal:true,answers_needed:false}} as never)).toBeNull();
  expect(LIMITS_WHY_DEFAULT).not.toMatch(/\d/);
  const st={id:'mandate_signed',label:'Limits',authority:'needs_owner_signature',status:{kind:'waiting',on:'x',actor:'user'}} as never;
  const html=renderToStaticMarkup(<SigningCard st={st} stages={[st]} presets={{spec_revision:'t',money_unit:'USD',tiers:[]} as never} mandateWhy={LIMITS_WHY_DEFAULT}/>);
  expect(html).toContain('data-limits=');
 });
 it('the rail passes it',()=>{expect(src('./Wizard.tsx')).toContain('mandateWhy={limitsWhy(readiness)}');});
});
// "This page updates by itself" after a network error is cleared.
describe('a connection error clears itself once Orbit reads the network again',()=>{
 it('clears runError for rpc_unreachable when the status says the network answers',()=>{
  expect(src('./Wizard.tsx')).toContain("if (runError && readSinceLost && (rail?.complete || runErrorCode === 'rpc_unreachable') && !connectionStillDown(runErrorCode, setupStatus.data, chain)) setRunError(null);");
 });
});
// A setup opened without a wallet adopts the single deployed Safe, not only the recorded setup target.
// A quiet way back to Overview from setup once setup is finished, never in the middle of it.
describe('App routing',()=>{
 const app=src('../App.tsx');
 it('adopts the single deployed Safe',()=>{expect(app).toContain("['setup_target','single_deployed'].includes(status?.batch_prerequisites?.machine_source??'')");});
 it('offers Back to Overview only once setup is finished',()=>{expect(app).toContain('>Back to Overview</button>');expect(app).toMatch(/!adding&&setupDone&&\(scopes\.length>0\|\|!!readError\)&&/);expect(app).not.toMatch(/!adding&&\(scopes\.length>0/);});
});
