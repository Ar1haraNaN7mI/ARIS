import { ChevronRightIcon, MixerHorizontalIcon } from "@radix-ui/react-icons";
import { useId, useState } from "react";
import { routeReason, routeState } from "./keiHealthLabels";
import { remainingText } from "./dispatchWave";
import { efficiencySnapshot, PartnerMetrics } from "./PartnerEfficiency";
import { upperPrice } from "./publicPrice";
import { receiptDuration } from "./receiptSummary";
import type { Collaboration, KeyFit, ModelChoice, ModelEvidence, ModelQuality, ModelReference, Partner, RouteLoadFit, TaskCategory, TeamAgent } from "./teamTypes";
import "./model-choice-evidence.css";

export const categories: Record<TaskCategory, string> = {
  coding: "编程", research: "调研", writing: "写作", review: "审查",
  analysis: "分析", media: "多媒体", general: "通用",
};
const modes = { auto: "本地自动推荐", admin: "Admin 指定", fixed: "用户固定" };
const reasons: Record<NonNullable<ModelChoice["reason"]>, string> = {
  only: "当时只有这一个可用档案。",
  health: "其他线路当时正在冷却或恢复。",
  outcome: "根据同类任务的完成与验证记录选出此档案。",
  quality: "本项目的同类交付中，用户对这个模型的采纳率更高。",
  collaboration: "在直接上游组合相同的同类任务中，这个模型的交付采纳率更高。",
  partner_time: "与相同上游搭档时，这个模型从开工到交付的整轮耗时较短。",
  partner_cost: "与相同上游搭档时，这个模型的整轮估价较低。",
  time: "候选模型的完成表现相近，此模型单次调用耗时较短。",
  price: "剩余候选均有可比的公开价，此档案的参考价较低。",
  budget: "按全队当时的剩余额度比较，此模型预计占用的预算比例较低。",
  key_quota: "分配到此角色时，本地选模优先选择了 Key 额度预计够用的档案。",
  vision: "任务需要直接读取图片，已选择支持视觉输入的模型。",
  load: "同批角色可独立执行，分配到不同模型以分散负载。",
  route_load: "候选条件相近，优先选择了负载较低的线路。",
  default: "候选条件相近，沿用当时的默认档案。",
  order: "候选条件相近，按档案顺序选出此档案。",
};
export const comparison = "按 1 万输入、2 千输出 Token 且无缓存时的 KEI 公开价上界比较，按次计费采用单次价格。实际费用以账单为准。";

export function qualitySnapshot(quality?: ModelQuality | null) {
  if (!quality || !Number.isSafeInteger(quality.adopted) || quality.adopted < 0 ||
      !Number.isSafeInteger(quality.revise) || quality.revise < 0) return;
  const total = quality.adopted + quality.revise;
  if (!Number.isSafeInteger(total) || total === 0) return;
  return { total, adopted: quality.adopted, revise: quality.revise };
}

// Preserve the number of distinct upstream roles even when they share a
// category and model. A partial group would describe a different handoff.
export function upstream(inputs?: Partner[] | null) {
  if (!Array.isArray(inputs) || !inputs.length) return;
  const parts: { label: string; count: number }[] = [];
  let prev: Partner | undefined;
  for (const p of inputs) {
    if (!p || typeof p.category !== "string" || !Object.hasOwn(categories, p.category) ||
        typeof p.model !== "string" || !p.model || /\s|:\/\//.test(p.model)) return;
    // Match the canonical model, category order of the project feedback ledger.
    if (prev && (prev.model > p.model || (prev.model === p.model && prev.category > p.category))) return;
    if (prev && prev.model === p.model && prev.category === p.category) parts[parts.length - 1].count++;
    else parts.push({ label: categories[p.category] + " " + p.model, count: 1 });
    prev = p;
  }
  const label = parts.map(p => p.count > 1 ? p.label + " ×" + p.count : p.label).join(" ＋ ");
  return { label, key: JSON.stringify(inputs.map(p => [p.model, p.category])) };
}

export function collaborationSnapshot(value?: Collaboration | null) {
  if (!value || typeof value.category !== "string" || !Object.hasOwn(categories, value.category)) return;
  const group = upstream(value.inputs);
  const stats = qualitySnapshot(value);
  if (group && stats) return { category: value.category, ...group, ...stats,
    efficiency: efficiencySnapshot(value.efficiency, stats.total) };
}

export function Evidence({ history, quality, hasCollaboration }: {
  history?: ModelEvidence | null; quality?: ModelQuality | null; hasCollaboration?: boolean;
}) {
  const rated = qualitySnapshot(quality);
  if (!rated && !history?.turns) return hasCollaboration ? null : <span>暂无同类任务记录</span>;
  return <>
    {rated && <div className="mc-evidence">
      <span>同类交付评价 · 采纳 {rated.adopted.toLocaleString("zh-CN")} 份 · 需返工 {rated.revise.toLocaleString("zh-CN")} 份</span>
      {rated.total < 3 && <span className="mc-note">满 3 份评价后参与采纳率比较</span>}
    </div>}
    {history && history.turns > 0 && <RunEvidence history={history} />}
  </>;
}

function RunEvidence({ history }: { history: ModelEvidence }) {
  const ms = history.median_ms;
  const perTurn = [
    history.median_requests != null && Number.isFinite(history.median_requests) && history.median_requests >= 0
      ? `${history.median_requests.toLocaleString("zh-CN")} 次请求` : "",
    history.median_tokens != null && Number.isFinite(history.median_tokens) && history.median_tokens >= 0
      ? `${history.median_tokens.toLocaleString("zh-CN")} Token` : "",
  ].filter(Boolean);
  return <div className="mc-evidence">
    <span>同类任务完成 {history.completed}/{history.turns} 轮</span>
    <span>其中 {history.verified} 轮有验证通过记录</span>
    {ms != null && Number.isFinite(ms) && ms >= 0 && <span>单次调用耗时中位数 {receiptDuration(ms)}</span>}
    {history.completed > 0 && perTurn.length > 0 && <span>成功角色每轮用量中位数 {perTurn.join(" · ")}</span>}
  </div>;
}

export function RouteReference({ info }: { info: ModelReference }) {
  const { reference_usd: price, health } = info;
  return <>
    {price != null && Number.isFinite(price) && price >= 0 && <span className="mc-price">参考价 {upperPrice(price)}</span>}
    {health && <span className="mc-incident">{routeReason(health)} · {routeState(health)}</span>}
  </>;
}

const keyLabels: Record<KeyFit["status"], string> = {
  fits: "Key 额度预计够用", shortfall: "Key 额度预计不足",
  unlimited: "Key 未设限额", unknown_cost: "缺少公开价，Key 额度能否覆盖本次计划待确认",
};

function keySnapshot(fit?: KeyFit | null) {
  if (!fit || typeof fit.status !== "string" || !Object.hasOwn(keyLabels, fit.status) ||
      !Number.isSafeInteger(fit.roles) || fit.roles < 1 ||
      !Number.isSafeInteger(fit.requests) || fit.requests < fit.roles) return;
  return fit;
}

function routeSnapshot({ mode, reason, route_load: load }: ModelChoice) {
  if (!load || ![load.active_key, load.active_model, load.parallel_key, load.parallel_model]
    .every(n => Number.isSafeInteger(n) && n >= 0) ||
    load.active_model > load.active_key || load.parallel_model > load.parallel_key) return;
  if (load.active_key || load.parallel_key || (mode === "auto" && reason === "route_load")) return load;
}

function RouteLoad({ load }: { load: RouteLoadFit }) {
  return <section className="mc-key" aria-label="派工时的线路负载">
    <strong>派工时的线路负载 · 本机当前项目</strong>
    <div>{load.active_key
      ? `此 Key 当时有 ${load.active_key.toLocaleString("zh-CN")} 个进行中的请求，其中 ${load.active_model.toLocaleString("zh-CN")} 个使用此模型。`
      : "此 Key 当时没有进行中的请求。"}</div>
    <div>{load.parallel_key
      ? `同一依赖层另有 ${load.parallel_key} 个角色分到此 Key，其中 ${load.parallel_model} 个使用此模型。`
      : "同一依赖层只有本角色分到此 Key。"}</div>
  </section>;
}

function KeyEstimate({ fit, fixed }: { fit: KeyFit; fixed: boolean }) {
  const { roles, requests, status } = fit;
  const short = status === "shortfall";
  return <section className="mc-key" aria-label="创建角色时的 Key 额度评估">
    <div className="mc-evidence">
      <strong className={short ? "mc-incident" : undefined}>{keyLabels[status]}</strong>
      <span>{roles === 1 ? "本次计划仅本角色使用此 Key" : `本次计划共 ${roles} 个角色使用此 Key（含本角色）`}
        ，预计合计 {requests.toLocaleString("zh-CN")} 次请求</span>
    </div>
    {short && <div>{fixed && "已保留固定档案。"}估算不足仍可派工。可在「KEI 余额」刷新余额，或为后续任务更换模型档案。</div>}
    {status === "unknown_cost" && <div>可在「KEI 余额」刷新 KEI 公开价，供下次派工使用。</div>}
    {status === "unlimited" && <div>不限额仅指 Key，钱包、套餐和项目预算另计。</div>}
    <div className="mc-note">全组估算覆盖分工完成后的所有阶段。各角色按同类成功轮次的请求数中位数估算，缺少记录时计 1 次。
      {status !== "unlimited" && "费用按各自模型的参考价估算。"}
    </div>
    {(short || status === "unknown_cost") && <button type="button"
      onClick={() => window.dispatchEvent(new Event("aris-open-project-usage"))}>打开项目用量</button>}
  </section>;
}

export function Choice({ choice, savedAtWrite }: { choice: ModelChoice; savedAtWrite?: boolean }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  if (typeof choice.mode !== "string" || !Object.hasOwn(modes, choice.mode) ||
      typeof choice.category !== "string" || !Object.hasOwn(categories, choice.category)) return null;
  const budget = choice.budget_fit;
  const remaining = budget && remainingText(budget);
  const fit = keySnapshot(choice.key_fit);
  const load = routeSnapshot(choice);
  const quality = qualitySnapshot(choice.quality);
  const group = choice.collaboration?.category === choice.category ? collaborationSnapshot(choice.collaboration) : undefined;
  const effort = group?.efficiency;
  const short = fit?.status === "shortfall";
  const reason = choice.mode === "auto" && typeof choice.reason === "string" &&
    Object.hasOwn(reasons, choice.reason) && (choice.reason !== "key_quota" || fit) &&
    (choice.reason !== "route_load" || load) &&
    (choice.reason !== "collaboration" || (group && group.total >= 3 && group.adopted > 0)) &&
    (choice.reason !== "partner_time" || (effort && effort.samples >= 3)) &&
    (choice.reason !== "partner_cost" || (effort && effort.samples >= 3 && (savedAtWrite || effort.median_cost_microusd != null))) &&
    (choice.reason !== "quality" || (quality && quality.total >= 3 && quality.adopted > 0)) && reasons[choice.reason];
  return <div className="mc-choice">
    <button type="button" aria-expanded={open} aria-label="选模依据" aria-controls={open ? id : undefined}
      aria-describedby={short && !open ? id + "-warning" : undefined} onClick={() => setOpen(!open)}>
      <MixerHorizontalIcon />选模依据<ChevronRightIcon />
      <span>{savedAtWrite && "写入时留存 · "}{modes[choice.mode]} · {categories[choice.category]}</span>
      {short && !open && <strong className="mc-incident" id={id + "-warning"}>创建时 Key 额度预计不足</strong>}
    </button>
    {open && <div className="mc-body" id={id}>
      <div className="mc-evidence">
        <strong>创建角色时指派 {choice.model}</strong>
        {choice.suggested_model && choice.suggested_model !== choice.model &&
          <span>当时本地推荐 {choice.suggested_model}</span>}
        <RouteReference info={choice} />
      </div>
      {reason && <div>{reason}</div>}
      {load && <RouteLoad load={load} />}
      {choice.requires_vision && !(choice.mode === "auto" && choice.reason === "vision") && <div>任务需要直接读取图片。</div>}
      {fit && <KeyEstimate fit={fit} fixed={choice.mode === "fixed"} />}
      {group && <section aria-label="本次计划的搭档记录" className="mc-key">
        <strong>计划上游 · {group.label}</strong>
        <div>相同搭档的{categories[choice.category]}交付 · 采纳 {group.adopted} 份 · 需返工 {group.revise} 份</div>
        {effort ? <PartnerMetrics data={effort} total={group.total} context={savedAtWrite ? "memory" : "assignment"} /> :
          group.total < 3 && <span className="mc-note">这个组合的评价未满 3 份。</span>}
      </section>}
      <Evidence history={choice.history} quality={quality} hasCollaboration={!!group} />
      {budget && remaining && <>
        <div>选模时全队剩余 {remaining} · 本轮分派 {budget.assignments} 个角色</div>
        <div className="mc-note">本地推荐按角色均分余量来比较候选模型，执行时全队共享额度。请求数和 Token 分别取同类成功角色的每轮中位数。哪项缺少可比记录，整组就按该项基准比较（1 次请求、1.2 万 Token）。{budget.usd != null && "候选模型都有价格时，费用按参考请求数乘以单次参考价估算。"}</div>
      </>}
      <div className="mc-note">以上为创建角色时的记录。{(choice.reference_usd != null || budget?.usd != null ||
        (fit && fit.status !== "unlimited")) && comparison}实际请求见模型回执。</div>
    </div>}
  </div>;
}

export function AgentModelChoice({ agent }: { agent: TeamAgent }) {
  const choice = agent.model_choice;
  if (!choice?.model || choice.profile_id !== agent.profile_id) return null;
  return <Choice key={JSON.stringify([agent.id, agent.session_id, agent.profile_id, choice.model])} choice={choice} />;
}
