// The create step names the network being set up, never Base by default.
// Once the gas has arrived, the screen says so and the user starts setup with one click.
import {act,create} from 'react-test-renderer';
import {expect,it} from 'vitest';
import {Working,startLede,GAS_ARRIVED_TITLE} from './Working';
import type {Stage} from './types';

const stage={id:'safe_deployed',label:'Create',authority:'auto',receipt:null,status:{kind:'pending'}} as unknown as Stage;

it.each([['base','Base'],['mainnet','Ethereum'],['hyperevm','HyperEVM']])('names %s as %s',(chain,name)=>{
 expect(startLede(chain)).toBe(`Orbit can create your Orbit wallet on ${name} now. Nothing else is needed from you until you approve the setup.`);
});

it('says "on your network" when the network is unknown',()=>{
 expect(startLede(null)).toBe('Orbit can create your Orbit wallet on your network now. Nothing else is needed from you until you approve the setup.');
});

it('says the gas has arrived on the create screen, for the network being added',async()=>{
 let view!:ReturnType<typeof create>;
 await act(async()=>{view=create(<Working stage={stage} stages={[stage]} chain="hyperevm"/>);});
 const text=JSON.stringify(view.toJSON());
 expect(GAS_ARRIVED_TITLE).toBe('Your agent’s wallet is funded.');
 expect(text).toContain(GAS_ARRIVED_TITLE);
 expect(text).toContain('Orbit can create your Orbit wallet on HyperEVM now.');
 expect(text).not.toContain('on Base');
});

it('keeps "Creating your Orbit wallet." while it runs',async()=>{
 let view!:ReturnType<typeof create>;
 await act(async()=>{view=create(<Working stage={stage} stages={[stage]} chain="base" running/>);});
 expect(JSON.stringify(view.toJSON())).toContain('Creating your Orbit wallet.');
});

// A stop or unread-run sentence never sits under "Your agent’s wallet is funded."
it('uses a neutral title when the create step carries a stop sentence',async()=>{
 let view!:ReturnType<typeof create>;
 await act(async()=>{view=create(<Working stage={stage} stages={[stage]} chain="base" lede="Setup can’t continue right now."/>);});
 const text=JSON.stringify(view.toJSON());
 expect(text).not.toContain(GAS_ARRIVED_TITLE);
 expect(text).toContain('Your Orbit wallet isn’t created yet.');
});

// The click before the irreversible run shows who will own the wallet, in full.
it('shows the owner wallets on the gas-arrived screen',async()=>{
 const owner='0x'+'2'.repeat(40);
 let view!:ReturnType<typeof create>;
 await act(async()=>{view=create(<Working stage={stage} stages={[stage]} chain="base" owners={[owner]}/>);});
 const text=JSON.stringify(view.toJSON());
 expect(text).toContain('Your Orbit wallet will be owned by');
 expect(view.root.findAll(n=>n.props['data-address']===owner).length).toBeGreaterThan(0);
});
