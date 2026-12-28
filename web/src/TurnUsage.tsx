import { useEffect, useRef, useState } from "react";
import { ReaderIcon } from "@radix-ui/react-icons";
import { errorText, rpc } from "./api";
import { matchesUsage, type ConversationReport } from "./ConversationUsage";
import { Breakdown, matched, usd, type Summary } from "./ConversationBreakdown";

type Turn = { session_id: string; turn_id: string };
type Item = Turn & { label: string };
type Report = { report?: ConversationReport; error?: string };
type Scope = { workspace: string; token: string };

function difference(a?: Summary, b?: Summary) {
  if (!a || !b || a.incomplete || b.incomplete || a.turns !== 1 || b.turns !== 1 || !a.attempts || !b.attempts) return;
  const signed = (n: number) => (n > 0 ? "+" : "") + n.toLocaleString("zh-CN");
  const fields = ["请求 " + signed(b.attempts - a.attempts) + " 次"];
  if (a.input_tokens != null && b.input_tokens != null) fields.push("输入 " + signed(b.input_tokens - a.input_tokens));
  if (a.output_tokens != null && b.output_tokens != null) fields.push("输出 " + signed(b.output_tokens - a.output_tokens));
  if (matched(a) && matched(b)) {
    const delta = b.billed_usd! - a.billed_usd!;
    fields.push("KEI 额度折算 " + (delta < 0 ? "−" : delta > 0 ? "+" : "") + usd(Math.abs(delta)));
  }
  return fields.join(" · ");
}

export function TurnUsage({ items, token, workspace, label = "成果关联用量" }: Scope & { items: Item[]; label?: string }) {
  const [rows, setRows] = useState<Report[]>([]);
  const [pending, setPending] = useState<"local" | "billing">("local");
  const [busy, setBusy] = useState(true);
  const request = useRef<AbortController | null>(null);
  async function load(action: "local" | "billing") {
    if (request.current) return;
    const controller = request.current = new AbortController();
    setBusy(true); setPending(action);
    const { signal } = controller;
    const results = await Promise.all(items.map(async ({ session_id, turn_id }): Promise<Report> => {
      try {
        const report = await rpc<ConversationReport>(token, "usage/conversation", {
          workspace, session_id, turn_id, ...(action === "billing" && { with_billing: true }),
        }, signal);
        if (!matchesUsage(report, workspace, { session_id, turn_id }, action) ||
            report.lanes.some(lane => !Array.isArray(lane.models) || !lane.models.every(s => typeof s === "string")))
          throw new Error("回执与所选项目或轮次不符。");
        return { report };
      } catch (reason) { return { error: errorText(reason) || "本轮用量暂不可用。" }; }
    }));
    if (signal.aborted) return;
    setRows(results); setBusy(false); request.current = null;
  }
  useEffect(() => {
    let active = true;
    queueMicrotask(() => { if (active) void load("local"); });
    return () => { active = false; request.current?.abort(); request.current = null; };
  }, []); // The parent remounts this panel whenever the set of verified turns changes.
  const change = difference(rows[0]?.report?.totals, rows[1]?.report?.totals);
  return <section className="cu-panel" aria-label={label}>
    <p>按所列轮次的全部模型请求统计。点核对后才查询对应 Key 的 KEI 用量日志，折算额可能包含订阅额度。</p>
    {busy && <div role="status">{pending === "local" ? "正在读取本轮用量…" : "正在核对 KEI 日志…"}</div>}
    {change && <strong>{items[1].label}相比{items[0].label} · {change}</strong>}
    {rows.map(({ report, error }, index) => <div className="prc-turn"
      key={JSON.stringify([items[index].session_id, items[index].turn_id])}>
      <strong title={items[index].turn_id}>{items[index].label}</strong>
      {error && <div role="alert">{error}</div>}
      {report && <>
        {report.lanes.map((lane, i) => lane.models.length > 0 && <div key={i}>请求模型 · {lane.models.join("、")}</div>)}
        <Breakdown value={report.totals} cached={!!report.prices_at && Number.isFinite(Date.parse(report.prices_at))}
          billing={report.with_billing} />
      </>}
    </div>)}
    {rows.some(row => row.error) && <button type="button" disabled={busy} onClick={() => void load("local")}>重读本地用量</button>}
    {rows.some(({ report }) => report?.totals.attempts && !matched(report.totals)) &&
      <button type="button" disabled={busy} onClick={() => void load("billing")}>
        <ReaderIcon aria-hidden="true" />用 KEI Key 核对所列轮次
      </button>}
  </section>;
}
