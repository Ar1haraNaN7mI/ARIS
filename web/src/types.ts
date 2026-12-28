export type VisualStyle = "rhine" | "laterano";
export type Profile = { username: string; badge_id: string; visual_style?: VisualStyle };
export type AccessStatus = {
  enabled: boolean;
  unlocked: boolean;
  token: string;
  profile: Profile;
  startup?: {
    enabled: boolean;
    override_enabled?: boolean | null;
    reduced_motion: boolean;
    sound: boolean;
  };
};
export type Skill = {
  name: string;
  source: string;
  description: string;
  status: string;
};
export type Plugin = {
  id: string;
  name: string;
  tool_count: number;
  status: string;
};
export type ConversationChange =
  | { name: string }
  | { pinned: boolean }
  | { archived: boolean };
export type SessionSummary = {
  id: string;
  name: string | null;
  archived: boolean;
  pinned?: boolean;
  updated_at: string | null;
  event_count: number;
  task_id: string | null;
  state: string | null;
};
export type ResultSource = {
  result_id: string; team_id: string; team_name: string; agent_id: string; agent_name: string;
  session_id: string; turn_id: string; saved_at: string; files: string[];
  relation: "cited" | "searched" | "result";
};
export type MemoryReference = {
  id: string;
  updated_at: string;
  provided: boolean;
  searched: boolean;
  cited: boolean;
  via_results?: ResultSource[];
  needs_confirmation?: boolean;
};
export type MemoryPointer = Pick<MemoryReference, "id" | "updated_at">;
export type MemoryChange = {
  kind: "updated" | "withdrawn" | "flagged" | "cleared" | "merged" | "disabled" | "unavailable" | "restored";
  previous: MemoryPointer;
  current?: MemoryPointer;
};
export type KeiHealth = {
  state: "cooldown" | "probe_ready" | "probing";
  reason: "rate_limit" | "timeout" | "connection" | "server_error";
  http_status?: number | null;
  failures: number; retry_after_secs: number; last_failure_at_ms: number;
};
export type ModelReceipt = {
  stage: "admin" | "chat" | "worker";
  assigned_model?: string | null;
  call_id: string;
  attempt: number;
  route: "primary" | "protocol_retry" | "fallback";
  status: "success" | "truncated" | "failed" | "timeout" | "cancelled";
  elapsed_ms: number;
  http_status?: number | null;
  metered?: boolean;
  kei_gateway?: boolean;
  kei_request_id?: string | null;
  skipped_routes?: (KeiHealth & { model: string })[];
  usage: {
    model: string;
    protocol: "chat_completions" | "responses";
    requested_model?: string | null;
    reported_model?: string | null;
    request_id?: string | null;
    gateway_request_id?: string | null;
    upstream_request_id?: string | null;
    response_id?: string | null;
    input_tokens?: number | null;
    output_tokens?: number | null;
    cache_read_tokens?: number | null;
    cache_write_tokens?: number | null;
  };
};
export type SessionEvent = {
  id: string;
  type: string;
  text?: string;
  at: string;
  name?: string;
  call_id?: string;
  arguments?: unknown;
  ok?: boolean;
  content?: string;
  reasoning?: string | null;
  turn_id?: string;
  assistant_id?: string;
  references?: MemoryReference[];
  stage?: "refreshed" | "late";
  model_call_id?: string;
  changes?: MemoryChange[];
  receipt?: ModelReceipt;
  profile_id?: string | null;
  model_id?: string | null;
  family?: string | null;
};
export type Session = {
  id: string;
  name: string | null;
  events: SessionEvent[];
  cwd?: string;
  archived?: boolean;
  pending_mcp?: { task_id: string; question: string } | null;
};
export type SessionResult = {
  session: Session;
  task_id: string | null;
  state: string | null;
  sync?: { cursor: string; reset: boolean; event_count: number };
};
export function pendingMcpInput(result?: SessionResult | null) {
  const checkpoint = result?.session.pending_mcp;
  return checkpoint && result?.state === "waiting_event" && checkpoint.task_id === result.task_id
    ? checkpoint : undefined;
}
export type Bootstrap = {
  token: string;
  workspace: string;
  profile: Profile;
  model: { name: string; backend: string; ready: boolean; local: boolean };
  status: "ready" | "missing_credentials";
  startup?: {
    enabled: boolean;
    override_enabled?: boolean | null;
    next_enabled: boolean | null;
    sound: boolean;
    interactive: boolean;
    reduced_motion: boolean;
  };
  inventory_mode: "mounted";
  skills: Skill[];
  plugins: Plugin[];
  sessions: SessionSummary[];
  latest_sequence: number;
};
export type Envelope = {
  event_id?: string;
  sequence: number;
  event_type: string;
  task_id?: string | null;
  turn_id?: string | null;
  occurred_at: string;
  payload: Record<string, unknown>;
};
export type EventBatch = {
  events: Envelope[];
  next_sequence?: number;
  latest_sequence: number;
  timed_out?: boolean;
};
export type Approval = {
  request_id: string;
  call_id: string;
  name: string;
  summary: string;
  task_id: string | null;
  run_id: string | null;
};
export type Activity = {
  id: string;
  kind: "text" | "tool" | "reasoning";
  action?: "search" | "read";
  text: string;
  name?: string;
  ok?: boolean;
  finished?: boolean;
};
export type LiveTurn = {
  receipts?: SessionEvent[];
  running: boolean;
  taskId: string | null;
  turnId: string | null;
  lastSequence: number;
  entries: Activity[];
  error?: string;
  prompt?: string;
  status?: string;
  requestId?: number;
};
