import {useState} from 'react';

/** A prompt the owner copies with one click, and sees that it did. */
export function CopyPrompt({text}:{text:string}){
 const [copied,setCopied]=useState(false);
 return <button type="button" className="setup-prompt-box setup-prompt-copy" onClick={()=>{void navigator.clipboard?.writeText(text).then(()=>{setCopied(true);setTimeout(()=>setCopied(false),1600);}).catch(()=>{});}}>
  <span>“{text}”</span><span className="setup-prompt-state" aria-live="polite">{copied?'Copied':'Copy'}</span></button>;
}
