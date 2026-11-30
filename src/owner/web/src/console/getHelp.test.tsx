import {renderToStaticMarkup} from 'react-dom/server';
import {expect,it} from 'vitest';
import {GetHelp,SUPPORT_COMMAND} from './GetHelp';
import {SettingsPage} from './SettingsPage';
const props=(item:string)=>({item,safes:[],scopes:[],panel:null,onOpen:()=>{},onAddNetwork:()=>{},onRules:()=>{}}) as unknown as Parameters<typeof SettingsPage>[0];
// Settings → About Orbit says how to make the support file, with the command to copy and the
// manifest to read before sending.
it('About Orbit has Get help, with the command as copyable text and the manifest to read first',()=>{
 const html=renderToStaticMarkup(<SettingsPage {...props("orbit-version")}/>);
 expect(html).toContain('Get help');
 expect(html).toMatch(new RegExp(`<code data-support-command="[^"]*">${SUPPORT_COMMAND}</code>`));
 expect(html).toContain('aria-label="Copy command"');
 expect(html).toContain('Tell your agent:');
 expect(html).toContain('Make a support file for the Orbit team.');
 expect(html).not.toContain('BUNDLE-MANIFEST.json');
 expect(SUPPORT_COMMAND).toBe('orbit-mcp support-bundle');
});
it('Get help is only under About Orbit',()=>{
 const html=renderToStaticMarkup(<SettingsPage {...props("recovery")}/>);
 expect(html).not.toContain('Get help');
 expect(renderToStaticMarkup(<GetHelp/>)).toContain('never included');
});
