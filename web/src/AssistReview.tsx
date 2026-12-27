import type { Ref } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import { CollaborationIcon } from "./CollaborationIcon";
import { categories } from "./ModelChoiceEvidence";
import { duration } from "./PartnerEfficiency";
import { hasText, objectValue } from "./peerSources";
import { upperPrice } from "./publicPrice";
import type { TaskCategory } from "./teamTypes";

const states = { delivered: "已交回", declined: "已婉拒", closed: "已结束，未交回", pending: "待交回" };
const policies = {
  earlier: "至少三分之二的记录中，发起人结束后到交回的时间不短于并行时段。下次条件允许时，首次有效操作后就提醒分担。",
  keep: "至少三分之二的结果在双方并行时交回，保留完成两项有效操作后提醒的节奏。",
  observe: "继续观察后续交付时机。",
};

function count(value: unknown) {
  if (typeof value === "number" && Number.isSafeInteger(value) && value >= 0) return value;
}

function model(value: unknown) {
  if (hasText(value) && !/\s|:\/\//.test(value)) return value;
}

function category(value: unknown) {
  if (hasText(value) && Object.hasOwn(categories, value)) return categories[value as TaskCategory];
}

function invitation(value: unknown, index: number) {
  const row = objectValue(value);
  if (!row || !hasText(row.from) || !hasText(row.to) || typeof row.idle_only !== "boolean" ||
      typeof row.verified !== "boolean" || !hasText(row.status) || !Object.hasOwn(states, row.status)) return;
  const status = row.status as keyof typeof states;
  const verified = row.verified && status === "delivered";
  const result = status === "delivered" ? count(row.result_ms) : undefined;
  const start = count(row.start_ms);
  const ordered = result == null || start == null || start <= result;
  const overlap = count(row.overlap_ms);
  const tail = count(row.tail_ms);
  const requests = verified ? count(row.requests) : undefined;
  return {
    index, from: row.from, to: row.to, idle: row.idle_only, early: row.idle_only && row.early === true, status, verified,
    category: category(row.category),
    sender: verified ? model(row.requester_model) : undefined,
    helper: verified ? model(row.model) : undefined,
    start: ordered ? start : undefined, result,
    overlap: ordered && result != null && start != null && overlap != null && overlap <= result - start ? overlap : undefined,
    tail: result != null && tail != null && tail <= result ? tail : undefined,
    requests, tokens: requests != null ? count(row.tokens) : undefined,
    price: requests != null ? count(row.cost_microusd) : undefined,
  };
}

type Invitation = NonNullable<ReturnType<typeof invitation>>;

function adviceFor(row: Invitation, advice: unknown, single: boolean) {
  if (!Array.isArray(advice) || !row.idle || !row.verified || !row.sender || !row.helper || !row.category) return;
  let tip;
  for (const item of advice) {
    const entry = objectValue(item);
    // Preserve original positions when a malformed invitation was filtered.
    // A legacy tip without an index can only bind to a standalone exchange.
    if (!entry || (entry.row_index === undefined ? !single : entry.row_index !== row.index) ||
        entry.from !== row.from || entry.to !== row.to || entry.model !== row.helper ||
        entry.requester_model !== row.sender || category(entry.category) !== row.category ||
        !hasText(entry.policy) || !Object.hasOwn(policies, entry.policy)) continue;
    const samples = count(entry.samples);
    if (!samples || samples > 9 || (samples < 3 && entry.policy !== "observe")) continue;
    if (tip) return;
    tip = { samples, text: policies[entry.policy as keyof typeof policies] };
  }
  return tip;
}

export function assistSnapshot(value: unknown) {
  const source = objectValue(value);
  if (!Array.isArray(source?.rows)) return;
  const offers = count(source.offers);
  const rows = source.rows.map(invitation).filter((row): row is Invitation => !!row);
  if (!rows.length && !offers) return;
  return { offers, rows, incomplete: rows.length !== source.rows.length };
}

function time(ms: number | undefined) {
  return ms == null ? "暂无记录" : duration(ms);
}

function AssistRow({ row, tip }: { row: Invitation; tip: ReturnType<typeof adviceFor> }) {
  return <li>
    <div className="wr-assist-heading">
      <CollaborationIcon action={row.idle ? "idle_invite" : "cowork_invite"} />
      <strong>{row.from} → {row.to}</strong>
      <span className="wr-model">{row.idle ? "动态分担" : "普通协作"}{row.early && " · 已提前提醒"}{row.category && ` · ${row.category}`}</span>
      <span className={row.verified ? "wr-applied" : "wr-hint"}>{states[row.status]}</span>
    </div>
    {row.status === "delivered" && <p className="wr-model">{row.verified ? "回执已核实" : "回执未核实"}
      {row.sender && row.helper && <code> · {row.sender} → {row.helper}</code>}
    </p>}
    <dl className="wr-assist-times">
      <div><dt>邀请到开工</dt><dd>{time(row.start)}</dd></div>
      {row.status === "delivered" && <>
        <div><dt>邀请到交回</dt><dd>{time(row.result)}</dd></div>
        <div><dt>并行时段</dt><dd>{time(row.overlap)}</dd></div>
        <div><dt>发起人结束后</dt><dd>{time(row.tail)}</dd></div>
      </>}
    </dl>
    {row.requests != null ? <p className="wr-assist-usage">
      <span>独立协助整轮</span><span>{row.requests.toLocaleString("zh-CN")} 次请求</span>
      <span>{row.tokens != null ? `${row.tokens.toLocaleString("zh-CN")} Token` : "Token 记录不全"}</span>
      <span>{row.price != null ? `估价上限 ${upperPrice(row.price / 1e6)}` : "整轮估价暂缺"}</span>
    </p> : row.status === "delivered" && <p className="wr-model">暂无独立协助用量</p>}
    {tip && <p><span className="wr-applied">后续派工</span> · 参考本项目最近 {tip.samples} 个团队的同类记录。{tip.text}</p>}
  </li>;
}

export function AssistReview({ data, advice, panel }: {
  data: NonNullable<ReturnType<typeof assistSnapshot>>;
  advice: unknown;
  panel: Ref<HTMLDetailsElement>;
}) {
  const { rows, offers, incomplete } = data;
  const delivered = rows.filter(row => row.status === "delivered").length;
  return <details ref={panel} className="wr-assists">
    <summary>
      <CollaborationIcon action="capacity_offer" /><strong>分担复盘</strong>
      <span className="wr-model">{offers != null && `动态建议 ${offers} 次 · `}{incomplete && "可读"}邀请 {rows.length} 次 · 交回 {delivered} 次</span>
      <ChevronRightIcon className="wr-chevron" aria-hidden="true" />
    </summary>
    {rows.length > 0 && <ul>{rows.map(row => <AssistRow key={row.index} row={row}
      tip={adviceFor(row, advice, !incomplete && rows.length === 1)} />)}</ul>}
    {incomplete ? <p className="wr-hint">部分邀请记录不完整。</p>
      : !rows.length && <p className="wr-hint">本轮仅有建议，未发出协作邀请。</p>}
    {delivered > 0 && <p className="wr-model">并行时段从协助者开工算起，统计交回前与发起人本轮重叠的时间。发起人先结束时，另列到结果交回的时差。</p>}
    {rows.some(row => row.price != null) && <p className="wr-model">估价按复盘时本机保存的 KEI 公开价上限折算，实际费用以账单为准。</p>}
  </details>;
}
