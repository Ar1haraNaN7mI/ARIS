import { BarChartIcon, ChevronRightIcon, ReaderIcon, ReloadIcon } from "@radix-ui/react-icons";
import { useContext, useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "./api";
import { matchesDeliveryRoles } from "./settings/MemoryNavigation";
import { ProjectQueue, QueueContext, upperPrice } from "./settings/RefreshQueue";
import { QueueSelection, useQueueFields } from "./settings/QueueSelection";
import { labelRoles } from "./settings/teamLabels";
import { acceptedForTeams, changedAcceptance, sameMemories, validInboxTargets,
  type AcceptedTeam, type MemoryStamp, type SourceOrder } from "./settings/queuePlan";
import "./refresh-estimate.css";

type Role = { agent_id: string; session_id: string };
type Target = { id: string; revision: string } | { memory_id: string; latest_updated_at: string }
  | { inbox: true; revisions: { team_id: string; revision: string }[]; accepted?: AcceptedTeam[] };
type Props = {
  token: string; workspace: string; target: Target;
  teams: { team_id: string; lanes: Role[] }[];
};
type Usage = {
  calls: number; attempts: number; input_tokens: number | null; output_tokens: number | null;
  cache_read_tokens: number | null; low_usd: number | null; high_usd: number | null;
  matched_attempts: number; billed_usd: number | null;
};
type Totals = Usage & { roles: number; usage_roles: number; priced_roles: number; billed_roles: number };
const pricing = {
  token: "按 Token 计费", request: "按请求计费", no_receipts: "缺少上次回执",
  incomplete_usage: "上次用量不完整", not_kei: "本轮未使用 KEI", unavailable: "公开价暂不可用",
  unknown_model: "未找到模型价格", unsupported: "计费方式暂不支持",
};
type Lane = Role & Usage & {
  name: string; model: string | null; previous_model: string | null; turn_id: string;
  fallback_models?: string[];
  model_changed: boolean; pricing: keyof typeof pricing; billing_attempts: number;
  billing: "not_requested" | "unavailable" | "unmatched" | "partial" | "matched";
};
type Estimate = {
  workspace: string; generated_at: string; memory_id?: string | null; latest_updated_at?: string | null; inbox?: boolean;
  with_billing: boolean; pricing: "ready" | "unavailable" | "not_needed";
  incomplete: boolean; skipped_teams: number; totals: Totals;
  teams: (SourceOrder & { name: string; revision: string; totals: Totals; lanes: Lane[]; memories?: MemoryStamp[] })[];
};

function matches(value: Estimate, { workspace, target, teams }: Props, priced?: Estimate) {
  if (value.workspace !== workspace || value.with_billing !== !!priced || !!value.inbox !== ("inbox" in target) ||
    (priced && priced.teams.length !== value.teams.length) ||
    new Set(value.teams.map(t => t.team_id)).size !== value.teams.length) return false;
  if ("inbox" in target) {
    if (value.inbox !== true || value.memory_id != null || value.latest_updated_at != null || value.skipped_teams ||
      !validInboxTargets(value.teams) ||
      !teams.length || value.teams.length !== target.revisions.length || value.teams.length !== teams.length) return false;
    if (target.accepted !== undefined && !acceptedForTeams(value.teams, target.accepted)) return false;
    if (!value.teams.every((team, i) => {
      const requested = target.revisions[i];
      return team.team_id === requested.team_id && team.revision === requested.revision &&
        team.totals.roles === team.lanes.length &&
        (!priced || sameMemories(priced.teams[i].memories, team.memories));
    })) return false;
  } else if ("id" in target) {
    if (value.memory_id != null || value.teams.length !== 1 || value.teams[0].team_id !== target.id ||
      value.teams[0].revision !== target.revision) return false;
  } else if (value.memory_id !== target.memory_id || value.latest_updated_at !== target.latest_updated_at) return false;
  return value.teams.every(team => {
    // Only the first memory estimate can add roles for other pending edits.
    // A bill must still describe the exact plan the user just reviewed.
    const previous = priced?.teams.find(t => t.team_id === team.team_id);
    if (priced && previous?.revision !== team.revision) return false;
    const expected = previous ?? teams.find(t => t.team_id === team.team_id);
    const allowOtherEdits = !priced && "memory_id" in target;
    return !!expected && !!team.revision && (allowOtherEdits || team.lanes.length === expected.lanes.length)
      && matchesDeliveryRoles({ workspace, roles: expected.lanes }, value.workspace, team.lanes);
  });
}

const dollars = new Intl.NumberFormat("en-US", {
  style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: 8,
});
const usd = (n: number) => n > 0 && n < 1e-8 ? "<$0.00000001" : dollars.format(n);
const tokens = (n: number | null) => n == null ? "未知" : n.toLocaleString("zh-CN");
function price({ low_usd: low, high_usd: high }: Usage) {
  if (low == null || high == null) return "未计价";
  return low === high ? upperPrice(high) : usd(low) + " – " + upperPrice(high);
}
const subtotal = (n: number, total: number) => n > 0 && n < total ? "小计 " : "";

function Baseline({ usage }: { usage: Usage }) {
  return <>
    <div>上次交付 · {usage.attempts ? `${usage.calls} 次调用 · ${usage.attempts} 次请求` : "暂无请求回执"}</div>
    <div>Token · 输入 {tokens(usage.input_tokens)} · 输出 {tokens(usage.output_tokens)} · 缓存读取 {tokens(usage.cache_read_tokens)}</div>
  </>;
}

function Summary({ totals: t, billing }: { totals: Totals; billing: boolean }) {
  return <div className="re-summary">
    <div className="re-line">
      <strong>本轮参考价 {subtotal(t.priced_roles, t.roles)}{price(t)}</strong>
      <span>已计价 {t.priced_roles}/{t.roles} 个角色</span>
    </div>
    <Baseline usage={t} />
    <div>回执覆盖 {t.usage_roles}/{t.roles} 个角色</div>
    {billing && <div className="re-line">
      <strong>上次用量折算 {t.billed_usd == null ? "未完整匹配" : subtotal(t.billed_roles, t.roles) + usd(t.billed_usd)}</strong>
      <span>完整匹配 {t.billed_roles}/{t.roles} 个角色 · 匹配 {t.matched_attempts}/{t.attempts} 次请求</span>
    </div>}
  </div>;
}

function RoleEstimate({ lane }: { lane: Lane }) {
  return <details className="re-role">
    <summary>
      <ChevronRightIcon aria-hidden="true" />
      <span title={lane.agent_id}>{lane.name || lane.agent_id} · {lane.model || "本轮模型待确认"}</span>
      {!!lane.fallback_models?.length && <small>{lane.fallback_models.length} 个备用</small>}
      <strong>{price(lane)}</strong>
    </summary>
    <div className="re-body">
      <div>{pricing[lane.pricing]}{lane.model_changed && " · 本轮已换模型"}</div>
      {!!lane.fallback_models?.length && <div>备用顺序 · {lane.fallback_models.join(" → ")}</div>}
      <div>上次模型 · {lane.previous_model || "未知"}</div>
      <Baseline usage={lane} />
      {lane.model && lane.pricing !== "not_kei" && lane.billing_attempts < lane.attempts &&
        <div>可核对的 KEI 请求编号 · {lane.billing_attempts}/{lane.attempts}</div>}
      {lane.billing !== "not_requested" && <div>
        上次用量折算 {lane.billing === "matched" && lane.billed_usd != null ? usd(lane.billed_usd)
          : lane.billing === "unavailable" ? "用量日志暂不可用" : lane.billing === "unmatched" ? "未匹配" : "未完整匹配"}
        {" · "}匹配 {lane.matched_attempts}/{lane.attempts} 次请求
      </div>}
    </div>
  </details>;
}

function Results({ value, pending, batch, accepted }: {
  value: Estimate; pending: boolean; batch?: ReturnType<typeof useQueueFields>; accepted?: AcceptedTeam[];
}) {
  return <>
    {value.incomplete && <div className="re-warning">部分记录无法读取，以下仅统计已查到的数据。</div>}
    {value.pricing === "unavailable" && <div className="re-warning">KEI 公开价暂不可用，可先查看上次用量。</div>}
    {!!value.skipped_teams && <div>已跳过 {value.skipped_teams} 个团队</div>}
    {!value.teams.length ? <div>当前没有可更新的团队，请重新核对交付。</div> : <>
      <Summary totals={value.totals} billing={value.with_billing} />
      {value.inbox || (value.memory_id && value.latest_updated_at) ? <QueueSelection
        inbox={value.inbox} memory_id={value.memory_id ?? ""} latest_updated_at={value.latest_updated_at ?? ""}
        teams={value.teams} pending={pending} batch={batch} accepted={accepted}>
        {team => <details className="re-team" open={value.teams.length === 1}>
          <summary>
            <ChevronRightIcon aria-hidden="true" />
            <span title={team.team_id}>{team.name || team.team_id} · {team.totals.roles} 个角色</span>
            <small>{value.inbox && "关联 " + team.memories?.length + " 条记忆 · "}上次调用 {team.totals.calls} 次</small>
            <strong>{subtotal(team.totals.priced_roles, team.totals.roles)}{price(team.totals)}</strong>
          </summary>
          <div className="re-body">
            {value.teams.length > 1 && <Summary totals={team.totals} billing={value.with_billing} />}
            {labelRoles(team.lanes).map(lane => <RoleEstimate key={lane.agent_id} lane={lane} />)}
          </div>
        </details>}
      </QueueSelection> : labelRoles(value.teams[0].lanes).map(lane => <RoleEstimate key={lane.agent_id} lane={lane} />)}
      <div className="re-note">
        按各角色上次交付的用量和本轮模型估算，未计入 Admin 和复盘。区间受 KEI 公开分组价格和缓存命中情况影响。
        {value.teams.some(team => team.lanes.some(lane => lane.pricing === "request")) &&
          "按次计费时，下限按调用次数计算，上限计入上次重试。"}
        {value.teams.some(team => team.lanes.some(lane => !!lane.fallback_models?.length)) &&
          "预估上界已计入备用路径。"}
        {(value.inbox || value.memory_id) && "每个团队按全部待更新角色计算，可能包含其他改动。"}
        {value.with_billing && "仅折算全部请求都匹配的角色。日志额度可能来自订阅，钱包扣款请查看 KEI 账单。"}
        <time dateTime={value.generated_at}>{new Date(value.generated_at).toLocaleString("zh-CN")}</time>
      </div>
    </>}
  </>;
}

export function RefreshEstimate(props: Props) {
  const { token, workspace, target, teams } = props;
  const queue = useContext(QueueContext);
  // A memory opened through an answer may be outside the project settings.
  return !("id" in target) && !queue
    ? <ProjectQueue token={token} workspace={workspace}><RefreshEstimate {...props} /></ProjectQueue>
    : <Panel key={JSON.stringify([token, workspace, target, teams, "inbox" in target && queue?.epoch])} {...props} />;
}

function Panel(props: Props) {
  // Keep only the user's choices across quotes. The panel key retires them
  // when the inbox selection, plan, project or queue changes.
  const batch = useQueueFields("inbox" in props.target ? props.target.revisions : []);
  const [value, setValue] = useState<Estimate>();
  const [error, setError] = useState("");
  const [pending, setPending] = useState<"pricing" | "billing">();
  const request = useRef<AbortController | null>(null);
  const open = !!(value || pending || error);
  const lanes = value?.teams.flatMap(team => team.lanes) ?? [];
  const checkable = lanes.reduce((sum, lane) => sum + lane.billing_attempts, 0);
  const hasKeiRequests = lanes.some(lane => lane.attempts > 0 && !!lane.model && lane.pricing !== "not_kei");
  useLayoutEffect(() => () => request.current?.abort(), []);

  async function load(billing: boolean) {
    if (request.current) return;
    const controller = new AbortController();
    const { signal } = controller;
    request.current = controller;
    if (!billing) setValue(undefined);
    setPending(billing ? "billing" : "pricing");
    setError("");
    try {
      const { target } = props;
      const revisions = billing && "memory_id" in target
        ? value?.teams.map(({ team_id, revision }) => ({ team_id, revision })) : undefined;
      // A price refresh and optional bill cover the original quote. The
      // user's checked subset is applied only at dispatch.
      const accepted = "inbox" in target && target.accepted !== undefined
        ? acceptedForTeams(target.revisions, target.accepted) : undefined;
      if ("inbox" in target && target.accepted !== undefined) {
        const roster = new Set(props.teams.map(team => team.team_id));
        if (!accepted || roster.size !== props.teams.length || roster.size !== target.revisions.length ||
          target.revisions.some(row => !roster.has(row.team_id) || !row.revision?.trim())) throw new Error(changedAcceptance);
      }
      const result = "inbox" in target
        ? await rpc<Estimate>(props.token, "teams/estimateInbox", {
          revisions: target.revisions.map(({ team_id, revision }) => ({ team_id, revision })), with_billing: billing,
          ...(accepted && { accepted: accepted.flatMap(team => team.requests) }),
        }, signal)
        : await rpc<Estimate>(props.token, "teams/estimateRefresh", {
          ...target, with_billing: billing, ...(revisions && { revisions }),
        }, signal);
      if (signal.aborted) return;
      if (!matches(result, props, billing ? value : undefined)) throw new Error("估算与当前交付不一致，请重新核对交付。");
      setValue(result);
    } catch (reason) {
      if (!signal.aborted) { setValue(undefined); setError(errorText(reason)); }
    } finally {
      if (request.current === controller) { request.current = null; setPending(undefined); }
    }
  }

  function toggle() {
    if (!open) return void load(false);
    request.current?.abort();
    request.current = null;
    setValue(undefined);
    setPending(undefined);
    setError("");
  }

  return <div className="refresh-estimate">
    <div className="re-line">
      <button type="button" aria-expanded={open} onClick={toggle}>
        <BarChartIcon aria-hidden="true" />{"inbox" in props.target ? "预估所选团队用量与费用" : "预估用量与费用"}<ChevronRightIcon aria-hidden="true" />
      </button>
      {open ? <button type="button" disabled={!!pending} onClick={() => void load(false)}>
        <ReloadIcon aria-hidden="true" />重新估算
      </button> : <span className="re-note">点击后查询 KEI 公开价，不启动任务</span>}
    </div>
    {error && <div className="re-warning" role="alert">{error}</div>}
    {pending && <div role="status">{pending === "billing" ? "正在核对上次用量…" : "正在核对用量与公开价…"}</div>}
    {value && <>
      <Results value={value} pending={!!pending} batch={value.inbox ? batch : undefined}
        accepted={"inbox" in props.target ? props.target.accepted : undefined} />
      {checkable === 0 && hasKeiRequests && <div className="re-billing re-note">上次回执缺少可核对的 KEI 请求编号。</div>}
      {checkable > 0 && (!value.with_billing || value.totals.matched_attempts < checkable) && <div className="re-billing">
        {!value.with_billing && checkable < value.totals.attempts &&
          <div>可核对 {checkable}/{value.totals.attempts} 次请求，仅折算全部请求都匹配的角色。</div>}
        <button type="button" disabled={!!pending} onClick={() => void load(true)}>
          <ReaderIcon aria-hidden="true" />用 KEI Key 核对上次用量
        </button>
        <div className="re-note">仅查询相应 Key 的近期用量日志，按请求 ID 对照上次交付。</div>
      </div>}
    </>}
  </div>;
}
