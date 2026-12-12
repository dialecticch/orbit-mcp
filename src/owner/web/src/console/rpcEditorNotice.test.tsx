import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {RpcEditor} from './SettingsPanel';

// A saved connection that can't serve the pinned reads orders are checked with is named after the save, in the server's plain words.
const row={chain:'hyperevm',chain_id:999,editable:true,saved_endpoints:['https://a.example/…'],active_endpoints:['https://a.example/…'],activation_pending:false,reachable:true} as never;
describe('network connection notice',()=>{
 it('shows the save notice beside the connection',()=>{
  const words="Connection 1 doesn't read Hyperliquid account data for past blocks, which is how orders are checked, so orders through it are refused. Use a connection that can.";
  const html=renderToStaticMarkup(<RpcEditor row={row} revision="r" onSaved={()=>{}} notice={words}/>);
  expect(html).toContain("Connection 1 doesn&#x27;t read Hyperliquid account data");
 });
 it('shows nothing extra without one',()=>{
  const html=renderToStaticMarkup(<RpcEditor row={row} revision="r" onSaved={()=>{}}/>);
  expect(html).not.toContain('Hyperliquid account data');
 });
 // A list changed outside Orbit is said quietly on its row, instead of the "restart" line; nothing to click.
 it('says quietly when the saved list was changed outside Orbit',()=>{
  const words='Your connection settings were changed outside Orbit, so Orbit keeps using the connections you approved. Saving here replaces them.';
  const html=renderToStaticMarkup(<RpcEditor row={{...(row as object),activation_pending:true,not_approved:true} as never} revision="r" onSaved={()=>{}} changedOutside={words}/>);
  expect(html).toContain('keeps using the connections you approved');
  expect(html).not.toContain('Restart Orbit to use the new endpoints');
 });
 it('keeps the restart line for a saved change that is approved',()=>{
  const html=renderToStaticMarkup(<RpcEditor row={{...(row as object),activation_pending:true} as never} revision="r" onSaved={()=>{}}/>);
  expect(html).toContain('Restart Orbit to use the new endpoints');
 });
 // F3: connections no owner signature has shown yet say so on their row.
 it('says when the wallet has not approved the connections yet',()=>{
  const words='Your wallet hasn’t approved these connections yet. Save them and approve with your wallet.';
  const html=renderToStaticMarkup(<RpcEditor row={{...(row as object),awaiting_owner:true} as never} revision="r" onSaved={()=>{}} changedOutside={words}/>);
  expect(html).toContain('approve with your wallet');
 });
});
