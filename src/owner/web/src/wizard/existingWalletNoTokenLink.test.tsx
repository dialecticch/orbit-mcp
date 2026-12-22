import {describe,expect,it,vi} from 'vitest';
import {readFileSync} from 'node:fs';
import {renderToStaticMarkup} from 'react-dom/server';
import {LiveWizard} from './Wizard';
import type {NetworkCapability} from '../api';

vi.mock('./useRail',()=>({useRail:()=>({rail:null,env:null,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:null,error:null})}));

const network={chain:'robinhood',chain_id:4663,native_symbol:'ETH',environment:'mainnet',quick_setup:false,existing_safe_config:true,new_setup_available:false,setup_retired:false,existing_safe_manage:true,initial_setup_available:false,note:'Setup isn’t available here yet.'} as NetworkCapability;
const SECRET='owner-token-value-never-in-a-link';
const page=(onManage?:()=>void,over:Partial<NetworkCapability>={})=>renderToStaticMarkup(<LiveWizard chain="robinhood" token={SECRET} presets={{unavailable:'Fixture'}} network={{...network,...over}} onConsole={()=>{}} {...(onManage?{onManage}:{})}/>);

describe('a network where Orbit can’t set up a wallet',()=>{
 it('says so, never offers an existing wallet, and its only button is the way back',()=>{
  const html=page(()=>{});
  expect(html).toContain('Not available on this network yet');expect(html).toContain('Setup isn’t available here yet.');
  expect(html.match(/<button/g)).toHaveLength(1);expect(html).toContain('<button class="wz-primary">Back to Overview</button>');
  expect(html).not.toMatch(/existing|Configure your wallet/i);
  expect(html).not.toContain(SECRET);expect(html).not.toContain('token=');expect(html).not.toContain('<a ');
 });
 it('a network this release no longer sets up keeps its own title, with the same way back',()=>{
  const html=page(()=>{},{setup_retired:true});
  expect(html).toContain('Not available in this release');expect(html).toContain('Back to Overview');expect(html).not.toContain('Not available on this network yet');
 });
 it('shows no link at all where no way back is wired (never a ?token= address)',()=>{
  const html=page();
  expect(html).toContain('Not available on this network yet');expect(html).not.toContain('<button');
  expect(html).not.toContain(SECRET);expect(html).not.toContain('token=');expect(html).not.toContain('<a ');
 });
 it('builds no address with the token anywhere in the wizard',()=>{
  const source=readFileSync(new URL('./Wizard.tsx',import.meta.url),'utf8');
  expect(source).not.toMatch(/URLSearchParams\(\{\s*token/);
 });
 it('is always given the console by the page (the only place the wizard is mounted)',()=>{
  const adapter=readFileSync(new URL('./ProductionSetupAdapter.tsx',import.meta.url),'utf8');
  expect(adapter).toContain('onConsole={props.onExisting}');expect(adapter).toContain("onManage={()=>navigate({page:'home'");
  const app=readFileSync(new URL('../App.tsx',import.meta.url),'utf8');
  const mounts=app.split('<ProductionSetupAdapter ').slice(1);
  expect(mounts.length).toBe(2);
  for(const mount of mounts)expect(mount.split('/>')[0]).toContain('onExisting={');
 });
});
