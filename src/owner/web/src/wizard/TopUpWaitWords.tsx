import {useEffect,useRef,useState,type ReactNode} from 'react';
import {PLAN_SLOW,TOP_UP_WAIT_OLD_MS} from './openTransfer';
const LOOK_MS=10_000;
/** Orbit's words while it waits for an earlier top-up, as long as they are recent. Every read that lands brings a new `plan`; once
 *  the last one is older than TOP_UP_WAIT_OLD_MS, PLAN_SLOW shows instead, until a read works again. By the clock, so time this
 *  computer slept counts too. */
export function TopUpWaitWords({plan,words,children}:{plan:unknown;words:string;children:(line:string,old:boolean)=>ReactNode}){
 const read=useRef({plan,at:Date.now()}),[,look]=useState(0);
 if(read.current.plan!==plan)read.current={plan,at:Date.now()};
 useEffect(()=>{const t=setInterval(()=>look(n=>n+1),LOOK_MS);return()=>clearInterval(t);},[]);
 const old=Date.now()-read.current.at>=TOP_UP_WAIT_OLD_MS;
 return <>{children(old?PLAN_SLOW:words,old)}</>;
}
