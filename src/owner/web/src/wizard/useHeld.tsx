import { useEffect, useState } from "react";
/** True once `on` has stayed true for `ms`; false at once when it drops. For screens that are only sometimes a passing state,
 *  so they never flash. */
export function useHeld(on: boolean, ms: number): boolean {
  const [held, setHeld] = useState(false);
  useEffect(() => {
    if (!on) { setHeld(false); return; }
    const t = setTimeout(() => setHeld(true), ms);
    return () => clearTimeout(t);
  }, [on, ms]);
  return on && held;
}
/** Shows its children once mounted for `ms`; a screen that only passes by never appears. */
export function Held({ ms, children }: { ms: number; children: import("react").ReactNode }) {
  return useHeld(true, ms) ? <>{children}</> : null;
}
