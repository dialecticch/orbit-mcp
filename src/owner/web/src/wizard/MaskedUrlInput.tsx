import { useState, type InputHTMLAttributes } from "react";
/** Provider endpoint URLs often carry keys: masked by default, revealed only on request. Validation stays with the caller. */
export function MaskedUrlInput({ toggleClassName, ...props }: InputHTMLAttributes<HTMLInputElement> & { toggleClassName?: string }) {
  const [reveal, setReveal] = useState(false);
  return <span className="masked-url">
    <input {...props} type={reveal ? "url" : "password"} autoComplete="off" spellCheck={false}/>
    <button type="button" className={toggleClassName ?? "wz-ghost"} aria-pressed={reveal} disabled={props.disabled} onClick={() => setReveal(r => !r)}>{reveal ? "Hide" : "Show"}</button>
  </span>;
}
