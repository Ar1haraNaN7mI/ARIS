// A sub-cent estimate can be very small. Round the displayed upper bound up,
// ignoring just the floating point noise in sums like 0.1 + 0.2.
export const format = new Intl.NumberFormat("en-US", {
  style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: 8,
});
export function upperPrice(n: number | null) {
  if (n == null) return "未完整计价";
  const scaled = n * 1e8;
  return format.format(Math.ceil(scaled - scaled * Number.EPSILON * 8) / 1e8);
}
