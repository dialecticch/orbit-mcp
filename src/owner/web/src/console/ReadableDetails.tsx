const label = (key: string) => key.replace(/_/g, ' ').replace(/^./, c => c.toUpperCase());
export function ReadableDetails({ value, depth = 0 }: { value: unknown; depth?: number }) {
  if (value == null) return <span className="muted">Not supplied</span>;
  if (typeof value === 'boolean') return <span>{value ? 'Yes' : 'No'}</span>;
  if (typeof value !== 'object') return <span>{String(value)}</span>;
  const entries = Array.isArray(value) ? value.map((v,i) => [String(i + 1),v] as const) : Object.entries(value);
  if (!entries.length) return <span className="muted">None</span>;
  return <dl className="readable-details">{entries.map(([key,v]) => <div key={key}><dt>{label(key)}</dt><dd>{typeof v === 'object' && v !== null && depth >= 1
    ? <details><summary>Show details</summary><ReadableDetails value={v} depth={depth+1}/></details>
    : <ReadableDetails value={v} depth={depth+1}/>}</dd></div>)}</dl>;
}
