// First setup has no way out in the middle, and ends on the Overview.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
vi.mock('../console/ChainIcon',async o=>({...await o<typeof import('../console/ChainIcon')>()}));

let view:ReactTestRenderer;
afterEach(async()=>{await act(async()=>view?.unmount());});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};

it('"Open console" on the finished screen opens the Overview for that wallet',async()=>{
 const {SetupCompletion}=await import('./SetupFunding');
 const navigate=vi.fn();
 await act(async()=>{view=create(<SetupCompletion scope={scope} prompt={null} navigate={navigate} onAddChain={()=>{}}/>);});
 const open=view.root.findAll(n=>n.type==='button'&&n.children.join('')==='Open console')[0];
 expect(open).toBeTruthy();
 await act(async()=>{open.props.onClick();});
 expect(navigate).toHaveBeenCalledTimes(1);
 expect(navigate).toHaveBeenCalledWith({page:'home',scope});
});

// The guard that keeps "Back to Overview" away during first setup lives in smallRouting.test.tsx.
