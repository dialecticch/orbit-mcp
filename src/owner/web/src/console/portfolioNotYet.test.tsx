// With the wallet's module still in the setup approval, Orbit refuses a fresh portfolio read with `module_pending_in_owner_batch`.
// The page says Orbit's sentence as "not yet", never a failed load.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {PortfolioPage,portfolioNotYet,PORTFOLIO_NOT_YET} from './PortfolioPage';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});
const refusal=(code:string,message:string)=>Object.assign(new Error(message),{status:400,data:{code}});
const SENTENCE='Your balances show here once you approve your setup.';

it('reads only the typed code, and only with a sentence to show',()=>{
 expect(portfolioNotYet(refusal(PORTFOLIO_NOT_YET,SENTENCE))).toBe(SENTENCE);
 expect(portfolioNotYet(refusal('rpc_unavailable',SENTENCE))).toBeNull();
 expect(portfolioNotYet(refusal(PORTFOLIO_NOT_YET,'  '))).toBeNull();
 expect(portfolioNotYet(new Error(SENTENCE))).toBeNull();
});

it('shows Orbit’s sentence as not yet, with no failure and no retry',async()=>{
 vi.mocked(consoleCall).mockRejectedValue(refusal(PORTFOLIO_NOT_YET,SENTENCE));
 await act(async()=>{view=create(<PortfolioPage/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain(SENTENCE);
 expect(text).not.toContain('Couldn’t load your portfolio just now.');
 expect(text).not.toContain('Try again');
});

it('any other failure keeps the failed load and its retry',async()=>{
 vi.mocked(consoleCall).mockRejectedValue(refusal('rpc_unavailable','The network is busy.'));
 await act(async()=>{view=create(<PortfolioPage/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Couldn’t load your portfolio just now.');
 expect(text).toContain('Try again');
});
