import type { Counts, LaneUsage, UsageSummary } from "./usageReport";

export const count = (value: number) => Number.isSafeInteger(value) && value >= 0;
const counts = (c: Counts) => c && count(c.calls) && count(c.attempts) && c.attempts >= c.calls &&
  [c.input_tokens, c.output_tokens, c.cache_read_tokens].every(n => n === null || count(n));
const validCharge = (n: number | null) => n === null || (Number.isFinite(n) && n >= 0);
export function validUsage(row: UsageSummary | LaneUsage, billing: boolean) {
  return row && counts(row.actual) && counts(row.planned) && validCharge(row.high_usd) && validCharge(row.billed_usd) &&
    count(row.billing_attempts) && count(row.matched_attempts) && row.matched_attempts <= row.billing_attempts &&
    row.billing_attempts <= row.actual.attempts && (billing || (!row.matched_attempts && row.billed_usd === null));
}
export function validSummary(row: UsageSummary, billing: boolean) {
  return validUsage(row, billing) && count(row.roles) && row.roles > 0 &&
    [row.started_roles, row.verified_roles, row.billed_roles].every(n => count(n) && n <= row.roles) &&
    row.billed_roles <= Math.min(row.started_roles, row.verified_roles) &&
    (row.billed_roles > 0) === (row.billed_usd !== null) &&
    (row.delta_usd === null || (Number.isFinite(row.delta_usd) && row.billed_roles === row.roles));
}
