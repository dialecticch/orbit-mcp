import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {QuietChecking,QUIET_CHECK_MS} from './QuietChecking';
import {consoleCall} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
// Adding a network can sit on "Checking your setup…" while the spending plan's gas is on its way. After a short quiet moment
// the screen says what is pending, in plain words, with a way to check now.
let view:ReactTestRenderer;
afterEach(()=>{act(()=>view?.unmount());vi.useRealTimers();vi.clearAllMocks();});
const text=()=>JSON.stringify(view.toJSON());
const plan=(state:string)=>({status:'active',approved:true,networks:[{chain:'mainnet',name:'Ethereum',lines:[{id:'g',kind:'gas_route',words:'0.002 ETH from Base to your agent on Ethereum',state:{state}}]}]});
it('stays one quiet line at first, then names the gas still on its way',async()=>{
 vi.useFakeTimers();
 vi.mocked(consoleCall).mockResolvedValue(plan('attempted'));
 const onCheck=vi.fn();
 await act(async()=>{view=create(<QuietChecking chain="mainnet" onCheck={onCheck}/>);});
 expect(text()).toContain('Checking your setup…');expect(text()).not.toContain('Waiting for gas');
 await act(async()=>{vi.advanceTimersByTime(QUIET_CHECK_MS);});
 await act(async()=>{await Promise.resolve();});
 expect(text()).toContain('Waiting for network fees to arrive on Ethereum.');
 expect(text()).toContain('0.002 ETH from Base to your agent on Ethereum');
 const b=view.root.findAllByType('button').find(x=>[x.props.children].flat().join('')==='Check now')!;
 await act(async()=>{b.props.onClick();});
 expect(onCheck).toHaveBeenCalled();
});
it('says plainly that Orbit is slow when nothing is on its way',async()=>{
 vi.useFakeTimers();
 vi.mocked(consoleCall).mockResolvedValue(plan('sent'));
 await act(async()=>{view=create(<QuietChecking chain="mainnet" onCheck={()=>{}}/>);});
 await act(async()=>{vi.advanceTimersByTime(QUIET_CHECK_MS);});
 await act(async()=>{await Promise.resolve();});
 expect(text()).toContain('Still checking your setup.');
 expect(text()).not.toContain('Waiting for gas');
});
// With the RPC frozen, "Preparing your setup." turns into "Still checking your setup…" with Check now after the same quiet moment.
it('a working line turns into Still checking with Check now after a quiet moment',async()=>{
 const {LateLine}=await import('./QuietChecking');
 vi.useFakeTimers();
 const onCheck=vi.fn();
 await act(async()=>{view=create(<LateLine normal="Nothing for you to do." onCheck={onCheck}/>);});
 expect(text()).toContain('Nothing for you to do.');
 await act(async()=>{vi.advanceTimersByTime(QUIET_CHECK_MS);});
 expect(text()).toContain('Still checking your setup…');
 const b=view.root.findAllByType('button').find(x=>[x.props.children].flat().join('')==='Check now')!;
 await act(async()=>{b.props.onClick();});
 expect(onCheck).toHaveBeenCalled();
});

// "Still checking" alone doesn't say what for: after a minute the line names it, Check now keeps it, and the next step starts afresh.
it('a working line names what it waits for after a minute',async()=>{
 const {LateLine,NAMED_WAIT_MS}=await import('./QuietChecking');
 vi.useFakeTimers();
 const onCheck=vi.fn(),line=(w:string)=><LateLine normal="Nothing for you to do." waitsFor={w} onCheck={onCheck}/>;
 const press=()=>view.root.findAllByType('button').find(x=>[x.props.children].flat().join('')==='Check now')!.props.onClick();
 await act(async()=>{view=create(line('Waiting for packages.'));});
 await act(async()=>{vi.advanceTimersByTime(NAMED_WAIT_MS-1);});
 expect(text()).toContain('Still checking your setup…');expect(text()).not.toContain('Waiting for packages.');
 await act(async()=>{vi.advanceTimersByTime(1);});
 expect(text()).toContain('Waiting for packages.');expect(text()).not.toContain('Still checking');
 await act(async()=>{press();});
 expect(onCheck).toHaveBeenCalledTimes(1);expect(text()).toContain('Waiting for packages.');
 await act(async()=>{view.update(line('Waiting for approval.'));});
 expect(text()).not.toContain('Waiting for');
 await act(async()=>{view.update(line('Waiting for packages.'));});
 expect(text()).not.toContain('Waiting for');
 await act(async()=>{view.update(line('Waiting for approval.'));});
 await act(async()=>{vi.advanceTimersByTime(NAMED_WAIT_MS);});
 expect(text()).toContain('Waiting for approval.');
});

// A lone "Checking your setup…" heading is still there for a slow read (never a screen without one), but fades in only after a moment,
// so a read that lands at once shows no flash.
it('the quiet line waits a moment before it shows',async()=>{
 const {readFileSync}=await import('node:fs');
 const {renderToStaticMarkup}=await import('react-dom/server');
 const {QuietChecking}=await import('./QuietChecking');
 expect(renderToStaticMarkup(<QuietChecking chain="base"/>)).toContain('<h2 class="wz-h wz-quiet-later" role="status">Checking your setup…</h2>');
 const css=readFileSync(new URL('../quiet.css',import.meta.url),'utf8');
 expect(css).toMatch(/\.wz-quiet-later \{ animation: wz-quiet-later [^;]* \.8s both; \}/);
});
