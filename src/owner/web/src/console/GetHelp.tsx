// Settings > About Orbit says how to make the support file, with the command as text to copy, and that its list of contents is read first.
import {useState} from 'react';
import {Card,CardHead,Icon} from './ui';

/** The command, exactly (`orbit-mcp support-bundle`; `host_ops::SUPPORT_BUNDLE_HELP`). */
export const SUPPORT_COMMAND='orbit-mcp support-bundle';
export const GET_HELP_SUB='If something isn’t working, make a support file and send it to the Orbit team.';
// Lead with the agent (no Terminal for a non-technical owner); the command stays as the second way.
export const GET_HELP_ASK='Make a support file for the Orbit team.';
export const GET_HELP_STEPS='Tell your agent:';
export const GET_HELP_OR='Or, on the computer where Orbit runs, run this in Terminal:';
export const GET_HELP_CHECK='Before you send it, look at its list of contents. It shows every file and what was left out. Your keys, passphrases and this page’s sign-in are never included.';

/** The steps, for the "Get help" row on Settings. */
export function GetHelpBody() {
 const [copied,setCopied]=useState(false);
 return <>
  <p>{GET_HELP_SUB}</p>
  <p>{GET_HELP_STEPS} “{GET_HELP_ASK}”</p>
  <p>{GET_HELP_OR}</p>
  <p className="v-cmd"><code data-support-command>{SUPPORT_COMMAND}</code>
   <button type="button" className="v-icon-btn sm" aria-label={copied?'Command copied':'Copy command'} title={copied?'Copied':'Copy command'}
    onClick={()=>navigator.clipboard?.writeText(SUPPORT_COMMAND).then(()=>setCopied(true),()=>setCopied(false))}><Icon name={copied?'check':'copy'}/></button></p>
  <p>{GET_HELP_CHECK}</p>
 </>;
}
export function GetHelp() {
 const [copied,setCopied]=useState(false);
 return <Card as="section" aria-labelledby="set-help" data-settings-item="get-help">
  <CardHead id="set-help" title="Get help" sub={GET_HELP_SUB}/>
  <div className="v-card-body">
   <p className="v-small">{GET_HELP_STEPS} “{GET_HELP_ASK}”</p>
   <p className="v-small v-muted">{GET_HELP_OR}</p>
   <p className="v-small"><code data-support-command>{SUPPORT_COMMAND}</code>{' '}
    <button type="button" className="v-icon-btn sm" aria-label={copied?'Command copied':'Copy command'} title={copied?'Copied':'Copy command'}
     onClick={()=>navigator.clipboard?.writeText(SUPPORT_COMMAND).then(()=>setCopied(true),()=>setCopied(false))}><Icon name={copied?'check':'copy'}/></button></p>
   <p className="v-small v-muted">{GET_HELP_CHECK}</p>
  </div>
 </Card>;
}
