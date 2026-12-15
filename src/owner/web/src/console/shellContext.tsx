// What every page of the shell shares. The agent's state and the Pause control live here once, so the Home card, the Agent page
// and the sidebar footer can never disagree about whether the agent is running.
import {createContext,useCallback,useContext,useEffect,useRef,useState} from 'react';
import {getAgentState,setAgentPaused,type AgentRunState} from '../api';

export interface AgentControl {
 /** null while the first read is in flight. */
 state:AgentRunState|null;
 busy:boolean;
 /** One plain sentence when a Pause or Resume did not go through. */
 error:string|null;
 /** Opens the confirmation; nothing changes until it is confirmed. */
 requestPause:()=>void;
 resume:()=>void;
}
export interface ShellInfo {agent:AgentControl;plan:string|null}
const idle:AgentControl={state:null,busy:false,error:null,requestPause:()=>{},resume:()=>{}};
export const ShellContext=createContext<ShellInfo>({agent:idle,plan:null});
export const useShell=()=>useContext(ShellContext);

export const PAUSE_FAILED='Nothing changed. Orbit couldn’t pause your agent just now. Try again.';
export const RESUME_FAILED='Nothing changed. Orbit couldn’t resume your agent just now. Try again.';

/** The agent's state, read on open and every 30 s, with Pause behind a confirmation. */
export function useAgentControl(pollMs=30_000) {
 const [state,setState]=useState<AgentRunState|null>(null),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null),[confirming,setConfirming]=useState(false),[pausedNow,setPausedNow]=useState(false);
 const alive=useRef(true);
 // Promise.resolve first: a read that throws before it returns is still a failed read.
 const read=useCallback(()=>Promise.resolve().then(getAgentState).then(r=>{if(alive.current)setState(r.state);}).catch(()=>{if(alive.current)setState('unknown');}),[]);
 useEffect(()=>{alive.current=true;void read();const t=setInterval(()=>void read(),pollMs);return()=>{alive.current=false;clearInterval(t);};},[read,pollMs]);
 const change=(paused:boolean,onchain=false)=>{
  setBusy(true);setError(null);
  // A failed Pause keeps its confirmation open with the reason. A successful one closes it, or goes on to the
  // on-chain part when the owner ticked that too.
  Promise.resolve().then(()=>setAgentPaused(paused)).then(r=>{if(alive.current){setState(r.state);if(paused&&onchain)setPausedNow(true);else setConfirming(false);}})
   .catch(()=>{if(alive.current){setError(paused?PAUSE_FAILED:RESUME_FAILED);void read();}})
   .finally(()=>{if(alive.current)setBusy(false);});
 };
 const control:AgentControl={state,busy,error,requestPause:()=>{setError(null);setPausedNow(false);setConfirming(true);},resume:()=>change(false)};
 return {control,confirming,pausedNow,confirm:(onchain:boolean)=>change(true,onchain),cancel:()=>{setConfirming(false);setPausedNow(false);}};
}
