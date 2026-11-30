import type { ReactNode } from "react";

// ONE PRODUCER FOR WHAT THIS PAGE CALLS ITSELF: the title and subtitle are
// typed once, so `App` and `DegradedSign` cannot drift apart.
export const PAGE_TITLE = "ORBIT";
export const PAGE_SUBTITLE = "Your wallet. Your agent. Your control.";

/// The page's identity, plus whatever navigation the caller can honestly
/// offer. `DegradedSign` passes none: in the reduced view the tabs would be
/// buttons for surfaces that are not rendered.
export function PageHeader({ children }: { children?: ReactNode }) {
  return (
    <header className="page-header">
      <div className="brand-row">
        <div><h1 className="orbit-wordmark">{PAGE_TITLE}</h1><p className="sub">{PAGE_SUBTITLE}</p></div>
        <span className="owner-label">Owner workspace</span>
      </div>
      {children}
    </header>
  );
}
