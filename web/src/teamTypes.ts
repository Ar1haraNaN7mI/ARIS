export type ModelFamily = "deepseek" | "grok" | "gemini" | "gpt" | "glm" | "kimi";
export type TaskCategory = "coding" | "research" | "writing" | "review" | "analysis" | "media" | "general";
export type ModelEvidence = {
  turns: number; completed: number; verified: number; median_ms?: number | null;
  median_tokens?: number | null; median_requests?: number | null;
};
export type ModelQuality = { adopted: number; revise: number };
export type WorkflowScope = "focused" | "extended" | "condensed";
export type Workflow = {
  intents: TaskCategory[];
  scope?: WorkflowScope;
  nodes: { category: TaskCategory; depends_on: number[] }[];
};
export type WorkflowMode = ModelQuality & Omit<PartnerEfficiency, "samples"> & {
  mode: "solo" | "serial" | "parallel"; preferred?: boolean;
};
export type WorkflowGroup = Workflow & ModelQuality & { modes?: WorkflowMode[] | null };
export type Partner = { model: string; category: TaskCategory };
export type PartnerEfficiency = {
  samples: number; median_ms: number; median_requests: number;
  median_tokens?: number | null; median_cost_microusd?: number | null;
};
export type Collaboration = ModelQuality & {
  category: TaskCategory; inputs: Partner[]; efficiency?: PartnerEfficiency | null;
};
export type CoworkOrigin = {
  tunnel_id: string; invite_id: string; message_id: string;
  requester_id: string; requester_model: string;
  start_ms?: number | null; result_ms?: number | null;
};
export type CoworkGroup = ModelQuality & {
  requester_model: string; category: TaskCategory;
  started: number; timed: number; median_start_ms?: number | null; median_result_ms?: number | null;
  efficiency?: PartnerEfficiency | null;
};
export type CoworkChoice = {
  requested: string; reason: "quality" | "idle" | "time" | "cost" | "health"; evidence: CoworkGroup;
};
export type BudgetRemaining = { requests?: number | null; tokens?: number | null; usd?: number | null };
export type ModelReference = {
  model: string; reference_usd?: number | null; health?: import("./types").KeiHealth | null;
};
export type KeyFit = {
  status: "fits" | "shortfall" | "unlimited" | "unknown_cost"; roles: number; requests: number;
};
export type RouteLoadFit = {
  active_key: number; active_model: number;
  parallel_key: number; parallel_model: number;
};
export type ModelChoice = ModelReference & {
  profile_id: string; category: TaskCategory; mode: "auto" | "admin" | "fixed";
  reason?: "only" | "health" | "outcome" | "quality" | "collaboration" | "partner_time" | "partner_cost" |
    "time" | "price" | "default" | "order" | "budget" | "vision" | "load" | "key_quota" | "route_load" | null;
  requires_vision?: boolean;
  budget_fit?: (BudgetRemaining & { assignments: number }) | null;
  key_fit?: KeyFit | null;
  route_load?: RouteLoadFit | null;
  quality?: ModelQuality | null;
  collaboration?: Collaboration | null;
  history?: ModelEvidence | null; suggested_model?: string | null;
};
export type ModelProfile = {
  id: string; name: string; family: ModelFamily; model: string;
  protocol?: "chat_completions" | "responses";
  base_url?: string; api_key_env?: string; thinking?: boolean;
  vision?: boolean; fallback_profile_ids?: string[];
  max_tokens?: number; temperature?: number; extra_body?: Record<string, unknown>;
};
export type KeiProfileStatus = {
  state: "ready" | "missing_key" | "missing_model" | "invalid";
  key_source: "gateway" | "profile";
  model?: string;
  protocol?: "responses" | "chat_completions";
};
export type KeiConfig = {
  base_url: string; profiles: ModelProfile[]; configured: boolean;
  profile_status?: Record<string, KeiProfileStatus>;
  health?: Record<string, import("./types").KeiHealth>;
  revision?: string; effective_model?: import("./types").Bootstrap["model"];
};
export type TunnelMessage = {
  id: string; seq: number; from: string; to: string; text: string; at: string;
  turn_id?: string; session_id?: string; run_id?: string; task_id?: string;
  idle_only?: boolean; idle_requested?: string | null;
  cowork_choice?: CoworkChoice | null;
  data?: unknown;
  data_json?: string;
  kind: "message" | "notice" | "question" | "answer" | "proposal" | "accept" | "cowork_invite" | "cowork_accept" | "cowork_decline" | "cowork_result";
  expects_reply?: boolean; reply_to?: string | null; proposal_id?: string | null; followup_closed_reason?: string | null;
};
export type TeamTunnel = {
  id: string; participants: string[]; topic: string; status: "open" | "closed" | "cancelled" | "interrupted";
  messages: TunnelMessage[]; decision?: { proposal_id: string; text: string; accepted_by: string[]; at: string } | null;
  created_at: string; updated_at: string; close_reason?: string | null;
};
export type TeamAgent = {
  id: string; name: string; role: string; profile_id: string; prompt: string;
  model_choice?: ModelChoice | null;
  requires_vision?: boolean;
  delivery?: "final" | "supporting" | "independent" | null;
  depends_on: string[]; files: string[]; session_id?: string | null;
  subagent_id?: string | null; task_id?: string | null; run_id?: string | null;
  status: "pending" | "running" | "waiting_input" | "completed" | "failed" | "cancelled";
  output?: string | null; error?: string | null;
};
export type BudgetLimits = { max_requests?: number | null; max_tokens?: number | null; max_usd?: number | null };
export type TeamBudget = {
  revision: string; started_at: string; limits: BudgetLimits; requests: number; in_flight: number;
  tokens: number; unknown_tokens: number; usd_high: number; unpriced: number; blocked?: string | null;
};
export type DispatchAction = {
  kind: "work" | "final_review" | "cowork" | "consult" | "peer" | "resume" | "admin" | "unknown";
  links?: { tunnel_id: string; message_id: string }[];
};
export type RecoveryRecord = {
  agent_id: string; session_id: string; name: string; previous_status: string;
  from_profile: string; to_profile: string; cause?: string | null; status: string;
  started_at?: string | null; ended_at?: string | null; turns: string[];
};
export type RecoveryRun = {
  id: string; started_at: string; ended_at?: string | null; status: string;
  retained: string[]; lanes: RecoveryRecord[];
};
export type Team = {
  id: string; name: string; goal: string;
  recoveries?: RecoveryRun[];
  followups?: {
    id: string; admin_session: string; admin_turn: string;
    roles: { agent_id: string; session_id: string; previous_turn?: string | null; selected: boolean; turns: string[];
      actions?: Record<string, DispatchAction> }[];
  }[];
  usage_budget?: TeamBudget | null;
  pinned?: boolean; archived?: boolean;
  status: "idle" | "planning" | "running" | "waiting_input" | "cancelling" | "completed" | "failed" | "cancelled";
  admin?: { session_id: string; profile_id: string; model_id: string; family: ModelFamily; phase: "planning" | "answered" | "delegated" | "failed" | "cancelled"; response: string; error?: string; request_id?: string; requested_effort?: string; applied_effort?: string };
  execution_budget?: { agent_ids: string[]; max_agent_runs: number; max_steps_per_agent: number; max_tokens_per_step: number; max_parallel: number; max_runtime_secs: number; finalization_window_secs?: number };
  dispatch_agent_ids?: string[] | null;
  agents: TeamAgent[]; files: string[]; tunnels?: TeamTunnel[];
  handoffs: { id: string; from: string; to: string; instruction: string; summary: string; at: string }[];
  checkpoints: { id: string; label: string; at: string; files: { path: string; exists: boolean; size: number }[] }[];
  events: { at: string; agent_id?: string | null; kind: string; message: string }[];
  messages?: { id: string; agent_id?: string | null; text: string; at: string; queued?: boolean; cascade?: boolean; source?: "user" | "admin" | null }[];
  created_at: string;
};
export type AgentDraft = Pick<TeamAgent, "id" | "name" | "role" | "profile_id" | "prompt" | "depends_on" | "files" | "delivery">;
export type TeamDraft = { name: string; goal: string; agents: AgentDraft[]; files: string[] };
export type TeamTemplate = TeamDraft & { id: string; description: string; category: string; builtin?: boolean };
export const statusLabels: Record<string, string> = {
  waiting_input: "等待补充信息",
  idle: "待开始", planning: "正在处理", pending: "待执行", running: "执行中", cancelling: "正在停止", completed: "已完成", failed: "未完成", cancelled: "已停止",
};
export const familyLabels: Record<ModelFamily, string> = {
  deepseek: "DeepSeek", grok: "Grok", gemini: "Gemini", gpt: "GPT / Codex", glm: "GLM", kimi: "Kimi",
};
