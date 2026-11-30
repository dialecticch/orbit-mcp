import {ChainIcon,chainName} from './ChainIcon';
import type { ReactNode } from 'react';
import { ReadableDetails } from './ReadableDetails';
import { clock, dayLabel } from './timelineModel';

export function actionLabel(kind?: string | null, reported?: string | null): string {
  // An approval reads as what it allows, never as the instruction's name (the timeline says the same).
  const approval = reported?.trim().match(/^approve[ _]\w*(?: · (.+))?$/i);
  if (approval) {
    const token = approval[1]?.trim();
    const plan = token && /^subscription/i.test(token) ? (/pro$/i.test(token) ? 'Pro' : /basic$/i.test(token) ? 'Basic' : '') : null;
    return plan === null ? (token ? `Allow spending of ${token}` : 'Allow a payment') : plan ? `Allow payment for your ${plan} plan` : 'Allow a plan payment';
  }
  if (reported?.trim()) return reported;
  const labels: Record<string,string> = {deposit:'Deposit',withdraw:'Withdrawal',withdrawal:'Withdrawal',swap:'Swap',bridge:'Bridge',erc20_transfer:'Token transfer',transfer:'Transfer',gas_top_up:'Fee top-up',approve:'Token approval',owner_approval:'Owner approval'};
  return kind ? labels[kind] ?? 'Action unavailable' : 'Action unavailable';
}
export function ActivityEntry({label,status,rawStatus,context,time,summary,chain,children}: {label:string;chain?:string|null;status?:string;rawStatus?:string;context:string;time?:number|null;summary?:ReactNode;children:ReactNode}) {
  const candidate = typeof time === 'number' && Number.isFinite(time) ? new Date(time*1000) : null;
  const date=candidate && Number.isFinite(candidate.getTime())?candidate:null;
  return <article className="activity-entry">
    <div className="activity-entry-heading"><h3><ChainIcon chain={chain}/>{label}</h3>{status&&<span className={`pill pill-${status.toLowerCase()}`}>{status}</span>}</div>{rawStatus&&!status&&<p className="small muted" data-raw-status hidden>{rawStatus}</p>}
    <p className="activity-context">{context}{date&&<> · <time dateTime={date.toISOString()}>{`${dayLabel(date.getTime()/1000,Date.now())} ${clock(date.getTime()/1000)}`}</time></>}</p>
    {summary&&<div className="activity-summary">{summary}</div>}
    {children!=null&&children!==false&&<details className="activity-details"><summary>Transaction details</summary><div className="activity-detail-content">{children}</div></details>}
  </article>;
}
export function Evidence({title,value}: {title:string;value:unknown}) {
  return value == null ? null : <section className="activity-evidence"><h4>{title}</h4><ReadableDetails value={value}/></section>;
}

export interface ActivityMetadata {
  category?: string | null;
  safe_address?: string | null; protocol?: string | null;
  kind: string | null; label: string | null; chain: string | null;
  /** A fact about the recorded action the label cannot carry, shown verbatim. */
  detail?: string | null;
  transaction_url: string | null; source: 'execution' | 'operation' | 'event' | 'unknown';
}
export function activityMetadata(row: object): ActivityMetadata | undefined {
  return (row as {activity?: ActivityMetadata}).activity;
}
export function transactionUrl(hash?: string | null, activity?: ActivityMetadata): string | null {
  if(!hash || !/^0x[0-9a-fA-F]{64}$/.test(hash) || !activity?.chain || !['execution','operation','event'].includes(activity.source) || !activity.transaction_url) return null;
  try {
    const url=new URL(activity.transaction_url);
    return url.protocol==='https:' && !url.username && !url.password && url.pathname.toLowerCase().endsWith(`/tx/${hash.toLowerCase()}`) ? url.href : null;
  } catch { return null; }
}
export function TransactionHash({hash,activity}: {hash?:string | null;activity?:ActivityMetadata}) {
  if(!hash)return null;
  const url=transactionUrl(hash,activity);
  return <section className="activity-evidence"><h4>Transaction{activity?.chain?` · ${chainName(activity.chain)}`:''}</h4>
    {url?<a href={url} target="_blank" rel="noopener noreferrer" aria-label={`View transaction ${hash} on ${activity?.chain?chainName(activity.chain):'this network'}`}>{hash}</a>:<span>{hash}</span>}
    {!url&&<p className="small muted">Explorer link unavailable for this record.</p>}
  </section>;
}
