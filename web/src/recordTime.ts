export function time(at: string) { const value = Date.parse(at); return Number.isFinite(value) ? value : 0; }

// Compare sub-millisecond server timestamps without treating a newer summary
// as covered by an earlier session record that happens in the same millisecond.
export function compareAt(a: string, b: string) {
  const millis = time(a) - time(b);
  if (millis) return millis;
  const remainder = (value: string) => (value.match(/\.(\d+)(?:Z|[+-]\d\d:\d\d)$/)?.[1] || "").padEnd(9, "0").slice(3, 9);
  return remainder(a).localeCompare(remainder(b));
}
