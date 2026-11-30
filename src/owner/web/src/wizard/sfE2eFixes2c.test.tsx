import {afterEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall} from '../api';
import {ExplicitSetupPlan} from './ExplicitSetupPlan';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));

// HyperEVM's catalog: Gas Top Up, Token Transfers, Starter Kit, Hyperliquid Perpetuals. No Subscription Payment Rail or Tokenized Stocks there.
const CATALOG=['dialectic/gas-top-up','dialectic/erc20-transfers','dialectic/starter-kit','dialectic/hyperliquid-perps'].map(id=>({package_id:id,name:id,chains:[999],access_min_tier:'free'}));
const SOURCE=['dialectic/starter-kit','dialectic/basic-ops-subscribe','dialectic/gas-top-up','dialectic/tokenized-stocks'];
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});
const text=()=>JSON.stringify(view!.toJSON());

describe('G5 (run 10): adding HyperEVM, Choose your packages',()=>{
 it('starts from the source wallet’s packages this network offers, and Continue is ready without an extra tick',async()=>{
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='list_packages')return {packages:CATALOG,unpinned_curators:[]};throw new Error('Unexpected '+name);});
  const onSelected=vi.fn(),onReady=vi.fn();
  await act(async()=>{view=create(<ExplicitSetupPlan chain="hyperevm" selected={[]} preselect={SOURCE} onSelected={onSelected} onReady={onReady}/>);});
  const picked=onSelected.mock.calls[onSelected.mock.calls.length-1]?.[0] as string[];
  expect([...picked].sort()).toEqual(['dialectic/gas-top-up','dialectic/starter-kit']);
  expect(text()).not.toContain('no longer available');
  // There is no "Export for owner approval" box to tick: on this network it is the only way to approve.
  expect(text()).not.toContain('Export for owner approval');
  expect(view!.root.findAllByType('input').length).toBe(4);
  await act(async()=>{view!.update(<ExplicitSetupPlan chain="hyperevm" selected={picked} preselect={SOURCE} onSelected={onSelected} onReady={onReady}/>);});
  expect(onReady.mock.calls[onReady.mock.calls.length-1]?.[0]).toBe(true);
 });
 it('says why Continue is off whenever it is',async()=>{
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='list_packages')return {packages:CATALOG,unpinned_curators:[]};throw new Error('Unexpected '+name);});
  const onReady=vi.fn();
  await act(async()=>{view=create(<ExplicitSetupPlan chain="hyperevm" selected={[]} onSelected={vi.fn()} onReady={onReady}/>);});
  expect(onReady.mock.calls[onReady.mock.calls.length-1]?.[0]).toBe(false);
  expect(text()).toContain('Choose at least one package.');
 });
});
