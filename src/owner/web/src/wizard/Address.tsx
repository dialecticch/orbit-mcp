// An address, in full, always and everywhere.
//
// Truncation is a correctness bug: a user verifies a funds destination by comparing the WHOLE string against the one they were
// given. `0x7A1c…9dEf` compares equal to any address sharing six leading and four trailing characters, which is exactly the
// shape an attacker grinds for. The ellipsis omits the part that distinguishes.
//
// This is the only way an address is rendered in the wizard, so a `short` prop must not be added here.

import { Fragment, useState } from "react";
import {addressExplorerUrl,chainKey} from './timeline';
import {UtilityButton} from './UtilityButton';

import {withGlyphs} from '../components/Glyph';
export function addressUrl(chain:string|number|null,value:string):string|null {
  if(!looksLikeAddress(value))return null;
  return addressExplorerUrl(chainKey(chain),value);
}
export function AddressText({text,chain}:{text:string;chain:string|number|null}) {
  return <>{text.split(/(0x[0-9a-fA-F]{40})(?![0-9a-fA-F])/g).map((part,i)=>{
    const href=addressUrl(chain,part);
    return href?<a className="wz-explorer-address" key={i} href={href} target="_blank" rel="noopener noreferrer" title="View address on explorer">{part}</a>:<Fragment key={i}>{withGlyphs(part)}</Fragment>;
  })}</>;
}

export function Address({ value, label, chain=null }: { value: string | null; label?: string; chain?:string|number|null }) {
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState(false);
  return (
    <div className="wz-address" data-address={value ?? undefined}>
      {label && <span className="wz-label">{label}</span>}
      {/* `break-all` on purpose: 42 characters must wrap BETWEEN characters
          rather than overflow or shrink to fit. A wrapped full address is
          verifiable; a truncated one is not. */}
      <code className="wz-mono wz-address-value">{value?<AddressText text={value} chain={chain}/>:"…"}</code>
      <UtilityButton
        icon={copied?'check':'copy'}
        title={copyError?'Select address to copy':copied?'Copied':`Copy ${label??'address'}`}
        aria-label={`Copy ${label ? `${label.toLowerCase()}${/address$/i.test(label) ? "" : " address"}` : "address"}`}
        disabled={!value}
        onClick={() => {
          if (value) {
            void navigator.clipboard.writeText(value).then(() => {
              setCopied(true); setCopyError(false);
            }).catch(() => setCopyError(true));
          }
        }}
      >
        {copyError ? "Select address to copy" : copied ? "Copied" : "Copy address"}
      </UtilityButton>
      <span className="sr-only" role="status">{copyError ? "Copy failed. Select the address and copy it manually." : copied ? `${label ?? "Address"} copied.` : ""}</span>
    </div>
  );
}

/** An address inside running text, still in full
 * and linked to the explorer when the chain is known, without the block
 * card. It has no copy control: it sits in a sentence; the block
 * [`Address`] is the one with a copy button. */
export function AddressInline({ value, label, chain=null }: { value: string; label?: string; chain?:string|number|null }) {
  return <span className="wz-address-inline" data-address={value} title={label}><code className="wz-mono"><AddressText text={value} chain={chain}/></code></span>;
}

/// A value that may be a configured name or an address. An address
/// goes through [`Address`] (full value, copy, explorer); a name is text.
export function SafeText({ value, label, chain=null }: { value: string | null | undefined; label?: string; chain?:string|number|null }) {
  if (!value) return <></>;
  const exact = value.trim();
  if (looksLikeAddress(exact)) return <Address value={exact} label={label} chain={chain}/>;
  // A decorated value never prints an address as raw text; each address in it goes through Address.
  const parts = value.split(/(0x[0-9a-fA-F]{40})(?![0-9a-fA-F])/g);
  if (parts.length === 1) return <>{value}</>;
  return <>{parts.map((part, i) => looksLikeAddress(part) ? <AddressInline key={i} value={part} label={label} chain={chain}/> : part)}</>;
}

/// True when a string looks like an address the rail should render in full.
/// Used by the receipt renderer so a detail value that IS an address gets the
/// full-width treatment rather than being squeezed into a table cell.
export function looksLikeAddress(v: string): boolean {
  return /^0x[0-9a-fA-F]{40}$/.test(v);
}
