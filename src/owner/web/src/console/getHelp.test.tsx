import {renderToStaticMarkup} from 'react-dom/server';
import {expect,it} from 'vitest';
import {GetHelp,SUPPORT_COMMAND} from './GetHelp';
// Settings → About Orbit says how to make the support file, with the command to copy and the
// manifest to read before sending.
it('Get help has the command as copyable text and the manifest to read first',()=>{
 const html=renderToStaticMarkup(<GetHelp/>);
 expect(html).toMatch(new RegExp(`<code data-support-command="[^"]*">${SUPPORT_COMMAND}</code>`));
 expect(html).toContain('aria-label="Copy command"');expect(html).toContain('Tell your agent:');expect(html).toContain('Make a support file for the Orbit team.');
 expect(html).not.toContain('BUNDLE-MANIFEST.json');expect(html).toContain('never included');expect(SUPPORT_COMMAND).toBe('orbit-mcp support-bundle');
});
