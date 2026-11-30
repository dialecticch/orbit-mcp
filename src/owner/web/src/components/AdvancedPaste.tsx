import { useId, useState } from "react";

// Advanced fallback: sign the message with ANY external tool (hardware /
// air-gapped / CLI / Orbit's signing page) and paste the hex. Same submit
// path as the wallet flow, for wallets not covered by the in-page
// connectors. signer_address is only for EIP-1271 contract owners.
export function AdvancedPaste({
  onSubmit,
  busy,
  message,
}: {
  onSubmit: (signature: string, signerAddress?: string) => void;
  busy: boolean;
  message: string;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [sig, setSig] = useState("");
  const [signer, setSigner] = useState("");

  return (
    <details className="advanced" open={open} onToggle={(e) => setOpen((e.target as HTMLDetailsElement).open)}>
      <summary>Advanced: paste a signature (hardware / air-gapped / CLI)</summary>
      <p className="muted small">
        Sign this exact message with your tool of choice (EIP-191 personal_sign), then paste the 65-byte hex.
      </p>
      <pre className="raw">{message}</pre>
      <label htmlFor={`${id}-signature`}>Signature</label>
      <input
        id={`${id}-signature`}
        className="mono"
        placeholder="0x… (65 bytes)"
        value={sig}
        onChange={(e) => setSig(e.target.value.trim())}
      />
      <label htmlFor={`${id}-signer`}>Contract owner address (optional)</label>
      <p id={`${id}-help`} className="muted small">Only when your approval key is a contract wallet (EIP-1271). Leave blank when signing with a normal wallet.</p>
      <input
        id={`${id}-signer`}
        aria-describedby={`${id}-help`}
        className="mono"
        placeholder="0x… contract owner"
        value={signer}
        onChange={(e) => setSigner(e.target.value.trim())}
      />
      <button
        disabled={busy || !sig}
        onClick={() => onSubmit(sig, signer || undefined)}
      >
        Submit pasted signature
      </button>
    </details>
  );
}
