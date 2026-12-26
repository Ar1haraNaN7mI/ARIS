import { useMemo, useState } from "react";
import { CheckIcon, CopyIcon, ExternalLinkIcon } from "@radix-ui/react-icons";
import type { SessionEvent } from "./types";
import { receiptDifferences, receiptDuration, receiptGroups, type ReceiptEvent } from "./receiptSummary";
import "./receipt-details.css";

const routes = { primary: "首选线路", protocol_retry: "切换协议重试", fallback: "备用线路" };
const protocols = { responses: "Responses", chat_completions: "Chat Completions" };
const outcomes = { success: "成功", truncated: "截断", failed: "失败", timeout: "超时", cancelled: "已取消" };
const ids = [
  ["request_id", "请求编号"], ["gateway_request_id", "网关编号"],
  ["upstream_request_id", "上游请求编号"], ["response_id", "响应编号"],
] as const;
const counters = [
  ["input_tokens", "输入"], ["output_tokens", "输出"],
  ["cache_read_tokens", "缓存读取"], ["cache_write_tokens", "缓存写入"],
] as const;
const clock = new Intl.DateTimeFormat("zh-CN", { timeStyle: "medium" });
const quantity = new Intl.NumberFormat("zh-CN");

// ArkAPI's common usage view accepts millisecond timestamps. Use the
// explicit OneAPI ID only, never the generic x-request-id fallback.
function keiLog(event: ReceiptEvent) {
  const { kei_gateway, kei_request_id: id, elapsed_ms, usage } = event.receipt;
  const at = Date.parse(event.at);
  if (kei_gateway !== true || !id || id !== usage.request_id ||
    !/^[A-Za-z0-9._:-]+$/.test(id) || !Number.isFinite(at)) return;
  const url = new URL("https://kei-code.com/usage-logs/common");
  // TanStack Router decodes bare JSON numbers. Force numeric IDs to stay strings.
  url.searchParams.set("requestId", /^\d+$/.test(id) ? JSON.stringify(id) : id);
  const margin = 10 * 60 * 1000;
  url.searchParams.set("startTime", String(Math.max(0, at - elapsed_ms - margin)));
  url.searchParams.set("endTime", String(at + margin));
  return url.href;
}

function Identifier({ label, value }: { label: string; value: string }) {
  const [state, setState] = useState<"idle" | "busy" | "copied" | "failed">("idle");
  async function copy() {
    setState("busy");
    try {
      await navigator.clipboard.writeText(value);
      setState("copied");
    } catch {
      setState("failed");
    }
  }
  return <div className="rc-id">
    <dt>{label}</dt>
    <dd>
      <code>{value}</code>
      <button type="button" title={"复制" + label} aria-label={"复制" + label} disabled={state === "busy"}
        onClick={() => void copy()} onBlur={() => setState("idle")}>
        {state === "copied" ? <CheckIcon aria-hidden="true" /> : <CopyIcon aria-hidden="true" />}
      </button>
      {state === "copied" && <span role="status">已复制</span>}
      {state === "failed" && <span className="rc-warning" role="alert">请选中编号手动复制</span>}
    </dd>
  </div>;
}

function Request({ event, ordinal }: { event: ReceiptEvent; ordinal: number }) {
  const receipt = event.receipt;
  const { usage, status } = receipt;
  const diff = receiptDifferences(receipt);
  const at = new Date(event.at);
  const log = keiLog(event);
  const outcome = status === "timeout" || status === "failed" ? "rc-failure" : status === "truncated" ? "rc-warning" : undefined;
  return <li className="rc-attempt">
    <div className="rc-line">
      <strong>调用 {ordinal} · 第 {receipt.attempt} 次尝试</strong>
      <span>{routes[receipt.route]}</span>
      <span>{protocols[usage.protocol]}</span>
      <b className={outcome}>{outcomes[status]}{receipt.http_status != null && " · HTTP " + receipt.http_status}</b>
      <span title={receipt.elapsed_ms + " ms"}>{receiptDuration(receipt.elapsed_ms)}</span>
      {Number.isFinite(at.getTime()) && <time dateTime={event.at} title={at.toLocaleString()}>{clock.format(at)}</time>}
    </div>
    <dl className="rc-models">
      <div><dt>指派模型</dt><dd>{receipt.assigned_model?.trim() || "未记录"}</dd></div>
      <div><dt>请求模型</dt><dd>{usage.requested_model?.trim() || "未记录"}
        {diff.request && <b className="rc-warning">与指派不同</b>}</dd></div>
      <div><dt>回执模型</dt><dd>{usage.reported_model?.trim() || "未回传"}
        {diff.response && <b className="rc-warning">与请求不同</b>}</dd></div>
    </dl>
    <div className="rc-line rc-tokens">
      <strong>Token</strong>
      {counters.map(([key, label]) => <span key={key}>{label} {usage[key] == null ? "未回传" : quantity.format(usage[key])}</span>)}
    </div>
    <dl className="rc-identifiers">
      {ids.map(([key, label]) => {
        const value = usage[key];
        return value && <Identifier key={key + value} label={label} value={value} />;
      })}
    </dl>
    {log && <a className="rc-kei-log" href={log} target="_blank" rel="noopener noreferrer"
      referrerPolicy="no-referrer" title="在 KEI API 打开这次请求的使用日志">
      查看 KEI 日志<ExternalLinkIcon aria-hidden="true" /></a>}
  </li>;
}

const filters = { all: "全部请求", mismatch: "模型名有差异", unsuccessful: "未成功", unknown: "未回传模型名" };
type Filter = keyof typeof filters;

export default function ReceiptDetails({ events }: { events: SessionEvent[] }) {
  const [filter, setFilter] = useState<Filter>("all");
  const attempts = useMemo(() => {
    const calls = new Map<string, number>();
    return [...receiptGroups(events).values()].flatMap(group => group.map(event => {
      const call = event.receipt.call_id;
      const ordinal = calls.get(call) ?? calls.size + 1;
      calls.set(call, ordinal);
      return { event, ordinal };
    }));
  }, [events]);
  const visible = attempts.filter(({ event }) => {
    const diff = receiptDifferences(event.receipt);
    if (filter === "mismatch") return diff.request || diff.response;
    if (filter === "unsuccessful") return event.receipt.status !== "success";
    if (filter === "unknown") return diff.unknown;
    return true;
  });
  return <div className="rc-detail">
    {attempts.length > 1 && <div className="rc-line rc-controls">
      <select aria-label="筛选模型回执" value={filter} onChange={e => setFilter(e.target.value as Filter)}>
        {Object.entries(filters).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
      </select>
      <span>{visible.length} / {attempts.length}</span>
    </div>}
    {visible.length ? <ol key={filter} aria-label="模型请求明细">
      {visible.map(item => <Request key={item.event.id} {...item} />)}
    </ol> : <span role="status">本轮没有匹配的请求</span>}
  </div>;
}
