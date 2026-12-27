import { useMemo, useState } from "react";
import { ArrowTopRightIcon, ChevronRightIcon, MagnifyingGlassIcon } from "@radix-ui/react-icons";
import { priceRange, usd } from "../ConversationBreakdown";
import type { Metrics, ProjectReport, Tasks, UsageConversation, UsageLane } from "./projectUsageApi";

export const number = (n: number) => n.toLocaleString("zh-CN");
export const duration = (ms: number) => ms < 1000 ? ms + " 毫秒" : ms < 60000
  ? (ms / 1000).toLocaleString("zh-CN", { maximumFractionDigits: 2 }) + " 秒"
  : Math.floor(ms / 60000) + " 分 " + Math.floor(ms % 60000 / 1000) + " 秒";
export const percent = (n: number, total: number) => total
  ? (n / total).toLocaleString("zh-CN", { style: "percent", maximumFractionDigits: 1 }) : "—";
export const sample = (n: number, attempts: number) => n + "/" + attempts + " 次";
export function estimate(m: Metrics) {
  if (!m.priced_attempts || m.low_usd === null || m.high_usd === null) return "未计价";
  return (m.priced_attempts < m.attempts ? "小计 " : "") + priceRange(m.low_usd, m.high_usd);
}
export function charge(m: Metrics) {
  return m.billed_usd === null ? "未核实" : (m.matched_attempts < m.attempts ? "小计 " : "") + usd(m.billed_usd);
}
export function coverage(m: Metrics, billing: boolean) {
  const history = "有历史核对编号 " + sample(m.billing_attempts, m.attempts) + "请求";
  if (!billing || !m.billing_attempts) return history;
  const configured = m.billing_attempts - m.unconfigured_attempts;
  const unmatched = configured - m.matched_attempts - m.unavailable_attempts;
  return [history, "本机配置可查 " + number(configured) + " 次",
    m.unconfigured_attempts && "缺少对应档案或可用 Key " + number(m.unconfigured_attempts) + " 次",
    m.unavailable_attempts && "日志或折算信息暂不可用 " + number(m.unavailable_attempts) + " 次",
    unmatched && "日志未匹配 " + number(unmatched) + " 次"].filter(Boolean).join(" · ");
}
export function tokens(m: Metrics) {
  return m.token_samples ? number(m.input_tokens + m.output_tokens) + (m.token_samples < m.attempts ? " · 部分" : "") : "未记录";
}
export function TaskLine({ tasks, project }: { tasks: Tasks; project?: boolean }) {
  const { completed, failed, cancelled, active } = tasks;
  const ended = completed + failed + cancelled;
  if (!ended && !active) return null;
  return <div className="pu-task">
    <strong>{project ? "项目任务" : "任务"} · 全部时间</strong>
    <span>完成 {number(completed)}</span><span>失败 {number(failed)}</span>
    <span>取消 {number(cancelled)}</span><span>进行中 {number(active)}</span>
    {ended > 0 && <span>已结束任务完成率 {percent(completed, ended)}</span>}
  </div>;
}

export function MetricDetail({ m, billing }: { m: Metrics; billing: boolean }) {
  if (!m.attempts) return <p>这段时间没有请求回执。</p>;
  return <dl className="pu-detail">
    <div><dt>模型请求</dt><dd>{number(m.calls)} 次调用 · {number(m.attempts)} 次请求 · 成功 {number(m.successful)} 次</dd></div>
    <div><dt>请求耗时</dt><dd>累计 {duration(m.elapsed_ms)} · 平均 {duration(Math.round(m.elapsed_ms / m.attempts))}</dd></div>
    <div><dt>请求路径</dt><dd>重试 {number(m.retries)} 次 · 备用模型请求 {number(m.fallbacks)} 次（含协议重试） · 超时 {number(m.timeouts)} 次</dd></div>
    <div><dt>Token</dt><dd>{m.token_samples ? <>输入 {number(m.input_tokens)} · 输出 {number(m.output_tokens)}
      {" · 已记录 " + sample(m.token_samples, m.attempts)}</> : "未记录"}</dd></div>
    <div><dt>缓存读取</dt><dd>{m.cache_samples
      ? number(m.cache_read_tokens) + " Token · 已记录 " + sample(m.cache_samples, m.attempts) : "未记录"}</dd></div>
    <div><dt>公开参考价</dt><dd>{estimate(m)} · 已计价 {sample(m.priced_attempts, m.attempts)}</dd></div>
    <div><dt>核对范围</dt><dd>{coverage(m, billing)}</dd></div>
    {billing && <div><dt>KEI 折算</dt><dd>{charge(m)} · 已匹配 {sample(m.matched_attempts, m.attempts)}</dd></div>}
  </dl>;
}

const kindLabels = { team: "协作会话", chat: "独立聊天", background: "后台任务", unassigned: "来源未确认" };
const stageLabels = new Map([["worker", "智能体"], ["admin", "管理员"], ["reviewer", "复盘"],
  ["chat", "独立聊天"], ["planner", "规划"], ["other", "其他"], ["unassigned", "来源未确认"],
  ["memory_sync", "记忆复核"], ["optimizer", "优化"], ["connection-test", "连接测试"]]);
type Source = { conversation: UsageConversation; lane?: UsageLane };
type Row = {
  key: string; title: string; sub: string; totals: Metrics; terms: string[];
  source?: Source; reported?: string[];
};
type Group = "conversations" | "lanes" | "models";
const groups = { conversations: "会话", lanes: "智能体", models: "模型" };
type Sort = "requests" | "usage" | "cost" | "timeouts";

function rowsOf(report: ProjectReport, group: Group): Row[] {
  if (group === "models") return report.models.map(model => ({
    key: model.name, title: model.name, sub: model.reported.length ? "回执 " + model.reported.join("、") : "未记录回执模型",
    terms: [], totals: model.totals, reported: model.reported,
  }));
  return report.conversations.flatMap<Row>((conversation, i) => {
    const { id, name, kind, lanes, archived } = conversation;
    const key = JSON.stringify([kind, id, i]);
    const marker = archived ? " · 已归档" : "";
    if (group === "conversations") return [{
      key, title: name || kindLabels[kind], sub: kindLabels[kind] + marker, totals: conversation.totals,
      terms: [id || "", ...lanes.flatMap(l => [l.name, ...l.models])], source: { conversation },
    }];
    return lanes.map((lane, n) => ({
      key: key + "/" + n, title: lane.name || "未标记角色", totals: lane.totals,
      sub: [name, stageLabels.get(lane.stage) || lane.stage].filter(Boolean).join(" · ") + marker,
      terms: [lane.agent_id || "", lane.session_id || "", ...lane.models], source: { conversation, lane },
    }));
  });
}

export type OpenSource = (conversation: UsageConversation, lane?: UsageLane) => void;
type DetailProps = { billing: boolean; openSource?: OpenSource; disabled: boolean };

function SourceDetail({ source: { conversation, lane }, openSource, disabled }: Omit<DetailProps, "billing"> & { source: Source }) {
  const { archived, kind } = conversation;
  const models = lane?.models ?? Array.from(new Set(conversation.lanes.flatMap(l => l.models)));
  const canOpen = (kind === "team" && (!lane || !!lane.session_id)) ||
    (kind === "chat" && (!lane || lane.session_id === conversation.id));
  return <>
    {!!models.length && <p>请求模型 · {models.join("、")}</p>}
    {!lane && kind === "team" && <p>团队成员 · {conversation.lanes.map(l => l.name).join("、") || "未记录"}</p>}
    <TaskLine tasks={lane?.tasks ?? conversation.tasks} />
    {archived ? <p className="pu-caption">在项目侧栏恢复归档后可打开会话。</p>
      : openSource && canOpen && <button className="sc-button" type="button" disabled={disabled}
        onClick={() => openSource(conversation, lane)}>
        <ArrowTopRightIcon aria-hidden="true" />{kind === "team" && lane ? "打开智能体会话" : "打开来源会话"}
      </button>}
  </>;
}

function UsageRow({ row, billing, openSource, disabled }: DetailProps & { row: Row }) {
  const [open, setOpen] = useState(false);
  const m = row.totals;
  return <details className="pu-row" onToggle={event => setOpen(event.currentTarget.open)}>
    <summary>
      <span className="pu-identity"><ChevronRightIcon aria-hidden="true" /><span><b>{row.title}</b><small>{row.sub}</small></span></span>
      <span>{number(m.attempts)} 次请求</span>
      <span>{m.token_samples ? tokens(m) + " Token" : "Token 未记录"}</span>
      <span>{billing ? charge(m) : estimate(m)}</span>
    </summary>
    {open && <div className="pu-expanded">
      {row.reported && <p>请求 {row.title} · 回执 {row.reported.join("、") || "未记录"}</p>}
      <MetricDetail m={m} billing={billing} />
      {row.source && <SourceDetail source={row.source} openSource={openSource} disabled={disabled} />}
    </div>}
  </details>;
}

export function ProjectUsageDetails({ report, openSource, disabled }: Omit<DetailProps, "billing"> & { report: ProjectReport }) {
  const [group, setGroup] = useState<Group>("conversations");
  const [sort, setSort] = useState<Sort>("requests");
  const [query, setQuery] = useState("");
  const billing = report.with_billing;
  const rows = useMemo(() => rowsOf(report, group), [report, group]);
  const visible = useMemo(() => {
    const q = query.trim().toLocaleLowerCase();
    const value = ({ totals: m }: Row) => sort === "usage" ? (m.token_samples ? m.input_tokens + m.output_tokens : -1)
      : sort === "cost" ? (billing ? m.billed_usd : m.high_usd) ?? -1
      : sort === "timeouts" ? m.timeouts : m.attempts;
    return rows.filter(r => [r.title, r.sub, ...r.terms].some(s => s.toLocaleLowerCase().includes(q)))
      .sort((a, b) => value(b) - value(a) || a.title.localeCompare(b.title, "zh-CN"));
  }, [rows, query, sort, billing]);
  if (!report.conversations.length && !report.models.length) return null;
  return <section className="pu-details" aria-label="用量明细">
    <div className="pu-tools">
      <div className="pu-switch" role="group" aria-label="汇总方式">
        {(Object.keys(groups) as Group[]).map(g => <button type="button" key={g} aria-pressed={group === g}
          onClick={() => { setGroup(g); setQuery(""); }}>{groups[g]}</button>)}
      </div>
      <label className="pu-find"><MagnifyingGlassIcon aria-hidden="true" />
        <input type="search" className="sc-input" aria-label="搜索用量明细" placeholder={"搜索" + groups[group]} value={query}
          onChange={e => setQuery(e.currentTarget.value)} /></label>
      <select className="sc-select" aria-label="用量排序" value={sort} onChange={e => setSort(e.currentTarget.value as Sort)}>
        <option value="requests">请求最多</option><option value="usage">Token 最多</option>
        <option value="cost">{billing ? "折算费用最高" : "预估费用最高"}</option><option value="timeouts">超时最多</option>
      </select>
    </div>
    <div className="pu-line pu-caption"><span>{visible.length} 条记录 · 点击展开明细</span><span>{billing ? "KEI 额度折算" : "公开参考价"}</span></div>
    {!visible.length && <p className="pu-empty">{query ? "没有匹配的记录" : "这段时间暂无明细"}</p>}
    {visible.map(row => <UsageRow key={group + "/" + row.key} row={row} billing={billing} openSource={openSource} disabled={disabled} />)}
    {group === "models" && <p className="pu-caption">按请求模型分组。一次调用可能使用多个模型，跨模型相加时会重复计算调用次数。</p>}
  </section>;
}
