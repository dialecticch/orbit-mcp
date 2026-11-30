import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {Card,CardHead,Donut,Drawer,LetterMark,NETWORK_COLORS,NetworkLabel,Notice,PageHead,Savebar,Seg,StatusPill,TYPE_COLORS,Toggle,TokenChip,shareText} from './index';

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();});

describe('v0.1.5 UI kit',()=>{
 it('page head, card and notice carry their structure and plain roles',()=>{
  const head=renderToStaticMarkup(<PageHead title="Packages" sub="What your agent can run." actions={<button>Add</button>}/>);
  expect(head).toContain('<h1>Packages</h1>');expect(head).toContain('<p>What your agent can run.</p>');expect(head).toContain('v-page-actions');
  expect(renderToStaticMarkup(<Card as="section"><CardHead title="Recent activity" level={3}/></Card>)).toBe('<section class="v-card"><div class="v-card-head"><div><h3>Recent activity</h3></div></div></section>');
  expect(renderToStaticMarkup(<Notice>Saved.</Notice>)).toContain('role="status"');
  expect(renderToStaticMarkup(<Notice tone="error">Couldn’t load your balances just now.</Notice>)).toContain('class="v-notice error" role="alert"');
 });
 it('seg marks the chosen option and reports only a change',()=>{
  const onChange=vi.fn();
  view=create(<Seg label="Show" options={[{id:'all',label:'All'},{id:'done',label:'Done'}]} value="all" onChange={onChange}/>);
  const [all,done]=view.root.findAllByType('button');
  expect(all.props['aria-pressed']).toBe(true);expect(done.props['aria-pressed']).toBe(false);
  all.props.onClick();done.props.onClick();
  expect(onChange).toHaveBeenCalledExactlyOnceWith('done');
  expect(view.root.findByProps({role:'group'}).props['aria-label']).toBe('Show');
 });
 it('toggle is a named switch',()=>{
  const onChange=vi.fn();
  view=create(<Toggle checked={false} onChange={onChange} label="Automatic renewal"/>);
  const sw=view.root.findByType('button');
  expect(sw.props.role).toBe('switch');expect(sw.props['aria-checked']).toBe(false);expect(sw.props['aria-label']).toBe('Automatic renewal');
  sw.props.onClick();expect(onChange).toHaveBeenCalledWith(true);
 });
 it('status pills always carry words',()=>{
  expect(renderToStaticMarkup(<StatusPill status="waiting">Waiting for you</StatusPill>)).toBe('<span class="v-pill waiting" data-status="waiting"><i aria-hidden="true"></i>Waiting for you</span>');
 });
 it('token chip: symbol and letter, an explorer link only when given, and no image',()=>{
  const plain=renderToStaticMarkup(<TokenChip symbol="usdc"/>);
  expect(plain).toContain('<span class="v-mono" aria-hidden="true">U</span>usdc');expect(plain).not.toContain('<img');expect(plain).not.toContain('href');
  const linked=renderToStaticMarkup(<TokenChip symbol="USDC" href="https://basescan.org/token/0x1" title="USDC on Base"/>);
  expect(linked).toContain('href="https://basescan.org/token/0x1"');expect(linked).toContain('rel="noreferrer"');expect(linked).toContain('opens the block explorer');
  expect(renderToStaticMarkup(<LetterMark text=" "/>)).toContain('·');
 });
 it('network label uses the bundled icon and the proper name',()=>{
  const html=renderToStaticMarkup(<NetworkLabel chain="base"/>);
  expect(html).toContain('<img');expect(html).toContain('Base');expect(html).not.toMatch(/src="https?:/);
  expect(renderToStaticMarkup(<NetworkLabel chain="mainnet" iconOnly/>)).toContain('<span class="v-sr">Ethereum</span>');
  expect(renderToStaticMarkup(<NetworkLabel chain="robinhood"/>)).not.toContain('<img');
 });
 it('save bar announces its message and holds the actions',()=>{
  const html=renderToStaticMarkup(<Savebar message="2 changes. You’ll sign once to apply them."><button>Review</button></Savebar>);
  expect(html).toContain('aria-live="polite"');expect(html).toContain('role="region"');expect(html).toContain('<button>Review</button>');
 });
});

describe('Donut',()=>{
 const parts=[{key:'dollars',label:'Dollars',value:750,color:TYPE_COLORS[0]},{key:'crypto',label:'Crypto',value:249,color:TYPE_COLORS[1]},{key:'dust',label:'Other',value:1,color:TYPE_COLORS[2]},{key:'none',label:'Stocks',value:0,color:TYPE_COLORS[3]}];
 it('summarises itself for screen readers and lists name, value and share',()=>{
  const html=renderToStaticMarkup(<Donut id="type" title="By type" parts={parts}/>);
  expect(html).toContain('role="img" aria-label="By type: Dollars 75%, Crypto 25%, Other &lt;1%"');
  expect(html).not.toContain('Stocks');
  expect((html.match(/<circle/g)??[]).length).toBe(3);
  expect(html).toContain('<span class="name">Dollars</span><span class="v-num">$750</span><span class="v-num pct">75%</span>');
  expect(html).toContain('stroke="var(--c1)"');expect(html).toContain('stroke-width="14"');
  // 2px gaps between slices, starting at 12 o'clock.
  const C=2*Math.PI*54;expect(html).toContain(`stroke-dasharray="${0.75*C-2} ${C}"`);expect(html).toContain('transform="rotate(-90 70 70)"');
  expect(html).toContain('<span class="v">By type</span>');
 });
 it('focus or hover on a legend row highlights its slice and puts the share in the centre',async()=>{
  await act(async()=>{view=create(<Donut id="net" title="By network" parts={[{key:'base',label:'Base',value:3,color:NETWORK_COLORS[0]},{key:'eth',label:'Ethereum',value:1,color:NETWORK_COLORS[1]}]}/>);});
  const row=()=>view!.root.findAll(n=>n.type==='li'&&n.props['data-seg']==='net:eth')[0];
  expect(row().props.tabIndex).toBe(0);
  await act(async()=>row().props.onFocus());
  expect(view!.root.findByProps({'data-donut':'net'}).props.className).toBe('v-donut is-hover');
  expect(view!.root.findAll(n=>n.type==='circle'&&n.props.className==='v-seg-arc on').map(n=>n.props['data-seg'])).toEqual(['net:eth']);
  expect(JSON.stringify(view!.toJSON())).toContain('"25%"');
  await act(async()=>row().props.onBlur());
  expect(view!.root.findByProps({'data-donut':'net'}).props.className).toBe('v-donut');
  const seg=view!.root.findAll(n=>n.type==='circle'&&n.props['data-seg']==='net:base')[0];
  await act(async()=>seg.props.onMouseEnter());
  expect(view!.root.findAll(n=>n.type==='li'&&n.props.className==='on').map(n=>n.props['data-seg'])).toEqual(['net:base']);
 });
 it('rounds shares plainly',()=>{expect(shareText(0,10)).toBe('0%');expect(shareText(1,0)).toBe('0%');expect(shareText(1,300)).toBe('<1%');expect(shareText(1,3)).toBe('33%');});
});

describe('Drawer',()=>{
 it('is a named modal dialog with a close button and an optional footer',()=>{
  const html=renderToStaticMarkup(<Drawer title="Swap 300 USDC" onClose={()=>{}} footer={<button>Approve</button>}><p>Above your review line.</p></Drawer>);
  expect(html).toContain('role="dialog" aria-modal="true" aria-labelledby=');expect(html).toContain('>Swap 300 USDC</h2>');expect(html).toContain('aria-label="Close"');expect(html).toContain('v-drawer-foot');
 });
 it('Escape and the scrim close it; focus moves in and goes back on close',async()=>{
  const doc=new EventTarget() as EventTarget&{activeElement:unknown};const opener={focus:vi.fn()};doc.activeElement=opener;
  vi.stubGlobal('document',doc);
  const onClose=vi.fn(),closeFocus=vi.fn();
  await act(async()=>{view=create(<Drawer title="Details" onClose={onClose}><p>Body</p></Drawer>,{createNodeMock:el=>el.type==='button'?{focus:closeFocus}:{}});});
  expect(closeFocus).toHaveBeenCalled();
  await act(async()=>{doc.dispatchEvent(Object.assign(new Event('keydown'),{key:'Escape'}));});
  expect(onClose).toHaveBeenCalledTimes(1);
  view!.root.findByProps({className:'v-scrim'}).props.onClick();
  expect(onClose).toHaveBeenCalledTimes(2);
  await act(async()=>view!.unmount());view=undefined;
  expect(opener.focus).toHaveBeenCalled();
 });
});
