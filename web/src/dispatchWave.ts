import { format } from "./publicPrice";
import { objectValue } from "./peerSources";
import type { BudgetRemaining, Team } from "./teamTypes";

export function remainingText({ requests, tokens, usd }: BudgetRemaining) {
  return [
    requests != null && Number.isFinite(requests) && requests >= 0 && `${requests.toLocaleString("zh-CN")} 次请求`,
    tokens != null && Number.isFinite(tokens) && tokens >= 0 && `${tokens.toLocaleString("zh-CN")} Token`,
    usd != null && Number.isFinite(usd) && usd >= 0 && (usd > 0 && usd < 1e-8 ? "<$0.00000001" : format.format(usd)),
  ].filter(Boolean).join(" · ");
}

const reasons = {
  requests: "请求余量有限", tokens: "Token 余量有限", usd: "受费用预算限制",
  parallel: "等待并发空位", dependency: "等待前置任务", files: "等待文件释放", cowork: "等待协作",
};
type Waiting = { agent_id: string; reason: keyof typeof reasons; blocked_by?: string[] | null };
type Wave = {
  parallel_limit: number; active: string[]; starting: string[]; queued: Waiting[];
  settled?: unknown;
  remaining_requests?: number | null; remaining_tokens?: number | null; remaining_usd?: number | null;
};
const ids = (value: unknown): value is string[] => Array.isArray(value) && value.every(id => typeof id === "string" && id.trim());

function parseWave(message: string): Wave | undefined {
  try {
    const data: Wave = JSON.parse(message);
    if (data && Number.isSafeInteger(data.parallel_limit) && data.parallel_limit > 0 &&
      ids(data.active) && ids(data.starting) && Array.isArray(data.queued) &&
      data.queued.every(row => typeof row?.agent_id === "string" && row.agent_id.trim() &&
        typeof row.reason === "string" && (row.blocked_by == null || ids(row.blocked_by)))) {
      const participants = [...data.active, ...data.starting, ...data.queued.map(row => row.agent_id)];
      if (new Set(participants).size === participants.length && data.active.length + data.starting.length <= data.parallel_limit) return data;
    }
  } catch { /* Older or incomplete records still have a time and a position in the team history. */ }
}

// Progress belongs to this batch, so replay must not infer it from today's
// session totals. A damaged optional row should never hide the queue.
function settledLines({ active, settled }: Wave, name: (id: string) => string) {
  if (!Array.isArray(settled)) return [];
  const byActor = new Map<string, string | undefined>();
  for (const value of settled) {
    const row = objectValue(value);
    if (!row || typeof row.agent_id !== "string" || !active.includes(row.agent_id) ||
      typeof row.requests !== "number" || !Number.isSafeInteger(row.requests) || row.requests <= 0) continue;
    const tokens = typeof row.tokens === "number" && Number.isSafeInteger(row.tokens) && row.tokens >= 0
      ? `${row.tokens.toLocaleString("zh-CN")} Token` : "Token 用量不完整，沿用原估算";
    const line = `本轮已结算 · ${name(row.agent_id)} · ${row.requests.toLocaleString("zh-CN")} 次请求 · ${tokens}`;
    // The payload is one cumulative reading per role, never a list of deltas.
    byActor.set(row.agent_id, byActor.has(row.agent_id) ? undefined : line);
  }
  return active.map(id => byActor.get(id)).filter(line => line !== undefined);
}

// Both the team timeline and the lane drawer use the same historical snapshot.
export function dispatchWave(team: Team, message: string, index: number) {
  const wave = parseWave(message);
  const waiting = new Map<string, string>();
  const title = `第 ${index} 批派工`;
  if (!wave) return { label: title, detail: "派工记录不完整，无法还原本批安排。", waiting };
  const names = new Map(team.agents.map(agent => [agent.id,
    team.agents.some(other => other.id !== agent.id && other.name === agent.name) ? `${agent.name}（${agent.id}）` : agent.name]));
  const name = (id: string) => names.get(id) || id;
  const remaining = remainingText({ requests: wave.remaining_requests, tokens: wave.remaining_tokens, usd: wave.remaining_usd });
  const lines = [`并发上限 ${wave.parallel_limit} 个角色`];
  if (remaining) lines.push(`当时全队剩余 ${remaining}`);
  if (wave.active.length) lines.push(`已在执行 · ${wave.active.map(name).join("、")}`);
  const progress = settledLines(wave, name);
  if (progress.length) lines.push(...progress, "从预计用量中扣除本轮已结算的部分后，每个运行中的角色至少按 1 次后续请求估算，再安排新角色并行执行。");
  if (wave.starting.length) lines.push(`本批启动 · ${wave.starting.map(name).join("、")}`);
  for (const row of wave.queued) {
    const reason = Object.hasOwn(reasons, row.reason) ? reasons[row.reason] : "等待调度";
    const cause = row.blocked_by?.length ? `${reason} · ${row.blocked_by.map(name).join("、")}` : reason;
    lines.push(`排队 · ${name(row.agent_id)} · ${cause}`);
    waiting.set(row.agent_id, cause);
  }
  if (wave.queued.some(row => ["requests", "tokens", "usd"].includes(row.reason))) {
    lines.push("并发数参考各角色的历史用量，缺少记录的项目按 1 次请求、1.2 万 Token 估算。发送请求前再核对上限。");
    if (wave.queued.some(row => row.reason === "usd")) lines.push("预估费用超过余量或缺少公开价时，团队会减少并发。");
  }
  const label = `${title} · 启动 ${wave.starting.length} · 排队 ${wave.queued.length}`;
  return { label, detail: lines.join("\n"), waiting };
}
