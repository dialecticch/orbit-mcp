import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {PackageDetails} from './PackageDetails';
import actual from './fixtures/starter-kit-details18.json';
describe('package detail producer presentation',()=>{
 it('renders actual exact18 zero-position response with friendly selected network first',()=>{
  const html=renderToStaticMarkup(<PackageDetails value={actual} chainId={8453}/>);
  expect(html.indexOf('Base')).toBeLessThan(html.indexOf('Ethereum'));expect(html).toContain('HyperEVM');
  expect(html).toContain('Installation alone does not activate these permissions');expect(html).toContain('No investment positions');
  expect(html).not.toContain('Show details');expect(html).not.toContain('manifest_sig');expect(html).not.toContain('Catalog verification');
 });
 it('does not claim actions from an incomplete declaration (synthetic negative over actual response shape)',()=>{
  const value={manifest:{chains:{'8453':{positions:[{positionId:'fixture-only',vars:{label:'Fixture position'}}]}}},declared_actions:{'8453':{status:'unavailable',reason:'Source unavailable',positions:[{position_id:'fixture-only',actions:[{name:'deposit_vault'}]}]}}};
  const html=renderToStaticMarkup(<PackageDetails value={value} chainId={8453}/>);expect(html).toContain('Fixture position');expect(html).toContain('Source unavailable');expect(html).not.toContain('Deposit');
 });
});
