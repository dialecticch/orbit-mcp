import {expect,it} from 'vitest';
import {initialPrompts} from './setupReads';
// The suggestions on "Your Orbit is ready" fit any token the user sent, not only USDC.
it('the Ready suggestions name no token',()=>{
 expect(initialPrompts.length).toBeGreaterThan(0);
 for(const p of initialPrompts)expect(p).not.toMatch(/USDC|WETH|ETH\b|%/);
});
