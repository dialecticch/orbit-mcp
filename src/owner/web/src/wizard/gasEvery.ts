/**
 * A wait between two fee top-ups in plain words, to follow "every": whole hours when it divides evenly ("8 hours", "hour"),
 * otherwise hours and minutes ("1 hour 30 minutes"). Mirrors Orbit's `gas_top_up::plain_interval`.
 */
export function gasEvery(seconds: number): string {
  const count = (n: number, unit: string) => (n === 1 ? `1 ${unit}` : `${n} ${unit}s`);
  const hours = Math.floor(seconds / 3600), minutes = Math.floor((seconds % 3600) / 60), rest = seconds % 60;
  if (hours === 1 && minutes === 0 && rest === 0) return "hour";
  const parts = ([[hours, "hour"], [minutes, "minute"], [rest, "second"]] as const).filter(([n]) => n > 0).map(([n, unit]) => count(n, unit));
  return parts.length ? parts.join(" ") : count(0, "second");
}
