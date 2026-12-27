import { ChevronRightIcon, MixerHorizontalIcon } from "@radix-ui/react-icons";
import { useState } from "react";
import { routeReason, routeState } from "./keiHealthLabels";
import { remainingText } from "./dispatchWave";
import { upperPrice } from "./publicPrice";
import { receiptDuration } from "./receiptSummary";
import type { ModelChoice, ModelEvidence, ModelReference, TaskCategory, TeamAgent } from "./teamTypes";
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
  time: "候选模型的完成表现相近，此模型单次调用耗时较短。",
  price: "剩余候选均有可比的公开价，此档案的参考价较低。",
  budget: "按全队当时的剩余额度比较，此模型预计占用的预算比例较低。",
  vision: "任务需要直接读取图片，已选择支持视觉输入的模型。",
  load: "同批角色可独立执行，分配到不同模型以分散负载。",
  default: "候选条件相近，沿用当时的默认档案。",
  order: "候选条件相近，按档案顺序选出此档案。",
};
export const comparison = "按 1 万输入、2 千输出 Token 且无缓存时的 KEI 公开价上界比较，按次计费采用单次价格。实际费用以账单为准。";

export function Evidence({ history }: { history?: ModelEvidence | null }) {
  if (!history?.turns) return <span>暂无同类任务记录</span>;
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

function Choice({ choice }: { choice: ModelChoice }) {
  const [open, setOpen] = useState(false);
  const budget = choice.budget_fit;
  const remaining = budget && remainingText(budget);
  return <div className="mc-choice">
    <button type="button" aria-expanded={open} aria-label="选模依据" onClick={() => setOpen(!open)}>
      <MixerHorizontalIcon />选模依据<ChevronRightIcon />
      <span>{modes[choice.mode]} · {categories[choice.category]}</span>
    </button>
    {open && <div className="mc-body">
      <div className="mc-evidence">
        <strong>创建角色时指派 {choice.model}</strong>
        {choice.suggested_model && choice.suggested_model !== choice.model &&
          <span>当时本地推荐 {choice.suggested_model}</span>}
        <RouteReference info={choice} />
      </div>
      {choice.mode === "auto" && choice.reason && reasons[choice.reason] && <div>{reasons[choice.reason]}</div>}
      {choice.requires_vision && !(choice.mode === "auto" && choice.reason === "vision") && <div>任务需要直接读取图片。</div>}
      <Evidence history={choice.history} />
      {budget && remaining && <>
        <div>选模时全队剩余 {remaining} · 本轮分派 {budget.assignments} 个角色</div>
        <div className="mc-note">本地推荐按角色均分余量来比较候选模型，执行时全队共享额度。请求数和 Token 分别取同类成功角色的每轮中位数。哪项缺少可比记录，整组就按该项基准比较（1 次请求、1.2 万 Token）。{budget.usd != null && "候选模型都有价格时，费用按参考请求数乘以单次参考价估算。"}</div>
      </>}
      <div className="mc-note">以上为创建角色时的记录。{(choice.reference_usd != null || budget?.usd != null) && comparison}实际请求见模型回执。</div>
    </div>}
  </div>;
}

export function AgentModelChoice({ agent }: { agent: TeamAgent }) {
  const choice = agent.model_choice;
  if (!choice?.model || choice.profile_id !== agent.profile_id) return null;
  return <Choice key={JSON.stringify([agent.id, agent.session_id, agent.profile_id, choice.model])} choice={choice} />;
}
