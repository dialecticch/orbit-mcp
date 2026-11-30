import type { ReactNode } from "react";

/** Lossless structured evidence: no fabricated fields or summarized-away values. */
export function DetailRows({ rows }: { rows: { label: string; value: ReactNode }[] }) {
  return <dl className="detail-rows">{rows.map((row, i) => <div key={`${row.label}:${i}`}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}</dl>;
}

export function EvidenceValue({ value }: { value: unknown }) {
  if (value === null || value === undefined) return <span>Not provided</span>;
  if (Array.isArray(value)) return <ol className="detail-list">{value.map((item, i) => <li key={i}><EvidenceValue value={item} /></li>)}</ol>;
  if (typeof value === "object") return <DetailRows rows={Object.entries(value).map(([label, item]) => ({label: label.replace(/_/g, " "), value: <EvidenceValue value={item} />}))} />;
  const lines = String(value).split(/\n+/).filter(Boolean);
  return lines.length > 1 ? <ul className="detail-list">{lines.map((line, i) => <li key={i}>{line}</li>)}</ul> : <span className="detail-value">{String(value)}</span>;
}
