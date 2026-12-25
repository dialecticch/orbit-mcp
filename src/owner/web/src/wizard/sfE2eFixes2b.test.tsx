import fs from 'node:fs';
import {renderToStaticMarkup} from 'react-dom/server';
import {describe,it,expect} from 'vitest';
import {planRefusedForGood,planSourceShort,SourceShortFund} from './SetupFunding';

const addr='0x'+'a'.repeat(40);
const reply=(funding:unknown)=>({status:'active',steps:[{id:'guardian:mainnet',state:'waiting',why:'Waits until your Safe there is set up.'},{id:'gas_route:mainnet',state:'waiting',why:'The agent’s wallet on Base doesn’t hold enough…',source_funding:funding}]});

describe('G3 (run 9): adding a network, a gas move short on Base is the owner’s step',()=>{
 it('reads the funding step Orbit names, only for this network’s gas move',()=>{
  const f={chain:'base',address:addr,shortfall_wei:'6400000000000000',amount:'0.0064 ETH'};
  expect(planSourceShort(reply(f),'mainnet')).toEqual(f);
  expect(planSourceShort(reply(f),'hyperevm')).toBeNull();
  expect(planSourceShort(reply({...f,address:'0x12'}),'mainnet')).toBeNull();
  expect(planSourceShort(reply(undefined),'mainnet')).toBeNull();
  expect(planSourceShort(null,'mainnet')).toBeNull();
 });
 it('shows the amount, the network, the address, and never "Nothing for you to do"',()=>{
  const html=renderToStaticMarkup(<SourceShortFund funding={{chain:'base',address:addr,shortfall_wei:'6400000000000000',amount:'0.0064 ETH'}} to="Ethereum"/>);
  expect(html).toContain('0.0064 ETH');
  expect(html).toContain('Base');
  expect(html).toContain(addr);
  expect(html).not.toContain('Nothing for you to do');
 });
 it('the add-network wait shows it in place of the running line',()=>{
  const s=fs.readFileSync(new URL('./Wizard.tsx',import.meta.url),'utf8');
  expect(s).toMatch(/sourceShort\?<SourceShortFund[\s\S]{0,200}:<p className="wz-lede" role="status">\{lowerFeesWords\(lowerWait\)\?\?\(priceWait\?PLAN_PRICE_WAIT:RUNNING_LEDE\)\}<\/p>/);
 });
});

// A plan read refused for good goes to the funding screen; busy or retryable answers read again.
it('a plan read refused for good is not read again forever',()=>{
  const err=(data:unknown)=>Object.assign(new Error('x'),{status:400,data});
  expect(planRefusedForGood(err({code:'source_gas_short',retry:false}))).toBe(true);
  expect(planRefusedForGood(err({code:'source_reserve_short',retry:false}))).toBe(true);
  expect(planRefusedForGood(err({code:'gas_price_unavailable',retry:true}))).toBe(false);
  expect(planRefusedForGood(err({code:'plan_busy'}))).toBe(false);
  expect(planRefusedForGood(new Error('network'))).toBe(false);
});
