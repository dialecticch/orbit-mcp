import {expect,it,vi} from 'vitest';
import {act,create} from 'react-test-renderer';
import type {NeedItem} from '../api';
import {NeedsYouList} from './NeedsYouList';
import {needTitle} from './timelineModel';

vi.mock('../api',async original=>({...await original<typeof import('../api')>()}));
// Two stop-losses that weren't placed share a title; Orbit sends title_at and the page adds the time, never "UTC".
const stop={id:'n:1',kind:'notice',title:'Your BTC stop-loss wasn’t placed',network:'hyperliquid',since:0} as NeedItem;
const at=new Date(2026,11,20,20,2).getTime()/1000, now=new Date(2026,11,20,22,0).getTime();
it('adds the order time or the end time, in the page’s own format',()=>{
 const ordered=needTitle({...stop,title_at:{kind:'ordered',at_unix:at}},now);
 expect(ordered.startsWith('Your BTC stop-loss wasn’t placed (ordered ')).toBe(true);
 expect(ordered).not.toMatch(/UTC/);
 expect(needTitle({...stop,title_at:{kind:'ended',at_unix:at}},now)).toMatch(/\(ended .+\)$/);
 // Yesterday's time carries its day, as the page's other times do.
 expect(needTitle({...stop,title_at:{kind:'ordered',at_unix:at-86400}},now)).toMatch(/\(ordered Yesterday .+\)$/);
});
it('leaves every other title as Orbit wrote it',()=>{
 expect(needTitle(stop,now)).toBe(stop.title);
 expect(needTitle({...stop,title_at:null},now)).toBe(stop.title);
 expect(needTitle({...stop,title_at:{kind:'ordered',at_unix:Number.NaN}},now)).toBe(stop.title);
});
it('the list shows two same-titled stop-losses apart',async()=>{
 const a:NeedItem={...stop,title_at:{kind:'ordered',at_unix:at}},b:NeedItem={...stop,id:'n:2',title_at:{kind:'ended',at_unix:at-3600}};
 let view:ReturnType<typeof create>;
 await act(async()=>{view=create(<NeedsYouList server={[a,b]} page={[]} onPage={()=>{}} onChanged={()=>{}}/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('(ordered ');expect(text).toContain('(ended ');expect(text).not.toContain('UTC');
});
