export function time(at: string) { const value = Date.parse(at); return Number.isFinite(value) ? value : 0; }

export function validRecordTime(value: string) {
  if (typeof value !== "string" || !/^\d{4}-\d\d-\d\dT(?:[01]\d|2[0-3]):\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)$/.test(value) ||
      !Number.isFinite(Date.parse(value))) return false;
  // Date.parse normalizes February 30. Check the calendar day separately,
  // retaining the original zone and sub-millisecond precision for the RPC.
  const day = value.slice(0, 10);
  return new Date(day).toISOString().slice(0, 10) === day;
}

// Compare sub-millisecond server timestamps without treating a newer summary
// as covered by an earlier session record that happens in the same millisecond.
export function compareAt(a: string, b: string) {
  const millis = time(a) - time(b);
  if (millis) return millis;
  const remainder = (value: string) => (value.match(/\.(\d+)(?:Z|[+-]\d\d:\d\d)$/)?.[1] || "").padEnd(9, "0").slice(3, 9);
  return remainder(a).localeCompare(remainder(b));
}
