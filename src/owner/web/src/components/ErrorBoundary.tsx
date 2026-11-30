import { Component, type ReactNode } from "react";

// A signing page never blanks silently. An uncaught render-phase error in
// the wallet/provider subtree would unmount the whole React root; this
// boundary logs the cause to the console and hands control to a degraded
// fallback that still lets the owner sign via the paste-a-signature escape
// hatch (which needs no wallet library).
export class ErrorBoundary extends Component<
  { fallback: (error: Error) => ReactNode; children: ReactNode },
  { error: Error | null }
> {
  state: { error: Error | null } = { error: null };

  static getDerivedStateFromError(error: Error) {
    return { error };
  }

  componentDidCatch(error: Error, info: unknown) {
    // Surface the true cause; the fallback also shows the message.
    console.error("owner page render error (caught by boundary):", error, info);
  }

  render() {
    if (this.state.error) return this.props.fallback(this.state.error);
    return this.props.children;
  }
}
