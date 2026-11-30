import { refusalData } from "../api";
import { Trouble } from "./Trouble";

/** A refused package save: one sentence for the user, and the exact words kept only for the agent. */
export interface PackageSaveRefusal { sentence: string; detail: string }

/** The user's sentence comes from the refusal's code, never its text. */
export function packageSaveRefusal(e: unknown): PackageSaveRefusal {
  const code = refusalData(e)?.code;
  const detail = e instanceof Error ? e.message : String(e);
  const sentence = code === "catalog_unpinned"
    ? "These packages come from a publisher this Orbit doesn’t trust yet. Your agent can set that up."
    : code === "catalog_unverified"
      ? "The package list couldn’t be verified, so nothing was saved. Check again in a moment."
      : "Your package choice couldn’t be saved. Try again, or ask your agent.";
  return { sentence, detail };
}

export function PackageSaveTrouble({ refusal }: { refusal: PackageSaveRefusal }) {
  const copy = () => { try { void navigator.clipboard?.writeText(`Saving the setup packages was refused: ${refusal.detail}`); } catch { /* the agent can read the refusal itself */ } };
  return <Trouble sentence={refusal.sentence} primary={{ label: "Copy details for your agent", onClick: copy }}/>;
}
