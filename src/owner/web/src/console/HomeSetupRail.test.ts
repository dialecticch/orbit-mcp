import {afterEach,describe,expect,it,vi} from 'vitest';
import {readHomeRail} from './HomeSetup';

afterEach(()=>vi.unstubAllGlobals());

describe('Home reads the setup rail of a configured Safe with its scope',()=>{
 it('scoped once a Safe is set up on the network, by network before that',async()=>{
  const urls:string[]=[];
  const rail={outcome:'rail',chain:'base',rail:{safe:null,operator:null,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'collect_inputs',stages:[{id:'collect_inputs',label:'Gather inputs',status:{kind:'pending'},authority:'auto'}]},
   setup_scope:{chain:'base',chain_id:8453,safe:'base-safe',address:'0x'+'1'.repeat(40)}};
  vi.stubGlobal('fetch',vi.fn(async(url:string)=>{urls.push(url);return new Response(JSON.stringify(rail),{status:200});}));
  const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
  const env=await readHomeRail('base',scope,'t');
  expect(env.outcome).toBe('rail');
  const q=new URL(urls[0],'http://x').searchParams;
  expect(q.get('chain')).toBe('base');
  expect(JSON.parse(q.get('setup_scope')!)).toEqual({expected_destination_chain_id:8453,destination_safe:'base-safe',expected_destination_safe:scope.address});
  await readHomeRail('base',null,'t').catch(()=>null);
  expect(urls[1]).not.toContain('setup_scope');
 });
});
