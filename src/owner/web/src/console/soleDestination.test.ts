import {expect,it} from 'vitest';
import {soleDestination} from './soleDestination';
const source={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const eth={safe:'mainnet-safe',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
const route={page:'setup',journey:{kind:'add-chain',source,returnTo:'manage_networks',destination:{chain:'mainnet',chainId:1}}} as never;
const ask=[{code:'destination_selection_required',field:'destination'}];
it('continues with the one wallet that fits',()=>{
 const next=soleDestination(route,ask,[source,eth])!;
 expect(next.scope).toEqual(eth);
 expect((next.journey as {destination:{scope:unknown}}).destination.scope).toEqual(eth);
});
it('still asks when two wallets fit, or when something else is wrong',()=>{
 expect(soleDestination(route,ask,[source,eth,{...eth,safe:'other'}])).toBeNull();
 expect(soleDestination(route,[...ask,{code:'stale',field:'x'}],[source,eth])).toBeNull();
 expect(soleDestination(route,[],[source,eth])).toBeNull();
});
