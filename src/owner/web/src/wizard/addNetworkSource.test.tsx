import {afterEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import fs from 'node:fs';
import {statusArgs} from './statusSource';
import {AccessCodeGate} from './AccessCodeGate';

// A third network added while two Safes exist: a chain-only status read is refused (more than one source Safe), so every
// add-network status read names the journey's source with the chain.
describe('add-network status reads name the source',()=>{
 it('scope wins; then source + chain; else chain',()=>{
  expect(statusArgs('mainnet',{safe:'eth-safe'} as never,'base-safe')).toEqual({safe:'eth-safe'});
  expect(statusArgs('mainnet',undefined,'base-safe')).toEqual({safe:'base-safe',chain:'mainnet'});
  expect(statusArgs('base')).toEqual({chain:'base'});
 });
 let view:ReactTestRenderer|undefined;
 afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();});
 it('the access-code check sends the source too',async()=>{
  const fetchMock=vi.fn(async()=>new Response(JSON.stringify({access_code:{needed:false,masked:null}}),{status:200}));
  vi.stubGlobal('fetch',fetchMock);
  await act(async()=>{view=create(<AccessCodeGate chain="mainnet" token="t" source="base-safe"><p>child</p></AccessCodeGate>);});
  expect(JSON.parse((fetchMock.mock.calls[0] as unknown as [string,RequestInit])[1].body as string)).toEqual({safe:'base-safe',chain:'mainnet'});
 });
 const src=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');
 it('every add-network status read is wired to the source',()=>{
  expect(src('../App.tsx')).toContain("statusArgs(setupChain??'',undefined,adding&&route.journey?.kind==='add-chain'?route.journey.source.safe:undefined)");
  expect(src('./Wizard.tsx')).toContain('useSetupStatus(chain, token, !!rail, statusRevision, integration?.scope, integration?.sourceSafe)');
  expect(src('./Wizard.tsx')).toContain('readSetupStatus(chain, token, controller.signal,integration?.scope,integration?.sourceSafe)');
  expect(src('./ProductionSetupAdapter.tsx')).toContain('sourceSafe:source?.safe');
  expect(src('./ProductionSetupAdapter.tsx')).toContain('<AccessCodeGate chain={network.chain} token={token} source={source?.safe}>');
  expect(src('./StopFund.tsx')).toContain('useContext(StatusSource)');
 });
 it('with no source picked, the page asks which wallet to copy the setup from, not an error',()=>{
  const app=src('../App.tsx');
  expect(app).toContain('Copy the setup from which wallet?');
  expect(app).toMatch(/\['safe_required','source_safe_required'\]\.includes\(/);
 });
});
