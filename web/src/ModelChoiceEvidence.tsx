import { ChevronRightIcon, MixerHorizontalIcon } from "@radix-ui/react-icons";
import { useState } from "react";
import { routeReason, routeState } from "./keiHealthLabels";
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
  default: "候选条件相近，沿用当时的默认档案。",
  order: "候选条件相近，按档案顺序选出此档案。",
};
export const comparison = "按 1 万输入、2 千输出 Token 且无缓存时的 KEI 公开价上界比较，实际费用以账单为准。";

export function Evidence({ history }: { history?: ModelEvidence | null }) {
  if (!history?.turns) return <span>暂无同类任务记录</span>;
  const ms = history.median_ms;
  return <div className="mc-evidence">
    <span>同类任务完成 {history.completed}/{history.turns} 轮</span>
    <span>其中 {history.verified} 轮有验证通过记录</span>
    {ms != null && Number.isFinite(ms) && ms >= 0 && <span>单次调用耗时中位数 {receiptDuration(ms)}</span>}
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
      <Evidence history={choice.history} />
      <div className="mc-note">以上为创建角色时的记录。{choice.reference_usd != null && comparison}实际请求见模型回执。</div>
    </div>}
  </div>;
}

export function AgentModelChoice({ agent }: { agent: TeamAgent }) {
  const choice = agent.model_choice;
  if (!choice?.model || choice.profile_id !== agent.profile_id) return null;
  return <Choice key={JSON.stringify([agent.id, agent.session_id, agent.profile_id, choice.model])} choice={choice} />;
}
