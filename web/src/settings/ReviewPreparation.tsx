import { useContext, useId, useLayoutEffect, useRef, useState } from "react";
import { ArrowTopRightIcon, ChatBubbleIcon, ListBulletIcon, ChevronRightIcon, ReloadIcon } from "@radix-ui/react-icons";
import { errorText } from "../api";
import { RefreshEstimate } from "../RefreshEstimate";
import { MemoryNavigation } from "./MemoryNavigation";
import { QueueContext } from "./queuePlan";
import { openReviewSource } from "./reviewNavigation";
import { acceptedTeams, loadReviewPlan, type PlanStep, type ReviewPlan, type SelectedCheck } from "./reviewPlan";
import { labelRoles, labelTeams } from "./teamLabels";
import type { ReviewControls } from "./MemoryReview";
import { decisionKey } from "./reviewDecision";

type Props = {
  controls: ReviewControls; selected: SelectedCheck[];
  titles: Map<string, string>;
};

function reference({ request: { pointer: p } }: PlanStep, titles: Props["titles"]) {
  return (titles.get(p.id) || p.id) + " · v" + p.version + " · " + p.check_id;
}
function key({ request: { pointer: p } }: PlanStep) {
  return decisionKey(p, p.reviewed_at, p.check_id);
}

function Scope({ plan, titles, controls, pending, inspect }: Pick<Props, "controls" | "titles"> & {
  plan: ReviewPlan; pending: boolean; inspect: (item: PlanStep) => void;
}) {
  const queue = useContext(QueueContext);
  const navigation = useContext(MemoryNavigation);
  const teams = labelTeams(plan.teams, queue?.tags);
  const roles = teams.reduce((n, team) => n + team.roles.length, 0);
  const skipped = plan.items.filter(i => i.unavailable);
  const answers = plan.items.filter(i => !i.unavailable && i.check.kind === "answer");
  const assignments = new Map<string, PlanStep[]>();
  const assign = (team: string, role: string) => JSON.stringify([team, role]);
  for (const item of plan.items) {
    if (item.team_id && item.check.agent_id && !item.unavailable) {
      const id = assign(item.team_id, item.check.agent_id);
      const refs = assignments.get(id) ?? [];
      refs.push(item);
      assignments.set(id, refs);
    }
  }
  const extra = roles - assignments.size;
  return <>
    <div className="msync-line">
      <strong>交付更新 · {teams.length} 个团队 · {roles} 个角色</strong>
      <span>原回答 {answers.length} 条 · 暂不可用 {skipped.length} 条</span>
    </div>
    {plan.incomplete && <p className="msync-warn">部分记录无法核对，清单只包含已查到的来源。</p>}
    {!!teams.length && <>
      <p>按团队合并重复建议。{extra ? "同队还有 " + extra + " 个角色需要一并更新，已计入下方范围。" : "各团队按原有依赖顺序更新。"}</p>
      <div className="msync-roster">
        {teams.map(team => {
          return <section key={team.team_id} aria-label={team.name}>
            <strong title={team.team_id}>{team.name}</strong>
            <ol>{labelRoles(team.roles).map(role => {
              const refs = assignments.get(assign(team.team_id, role.agent_id));
              return <li key={role.agent_id}>
                <div><b title={role.session_id}>{role.name}</b>
                  <span data-extra={!refs}>{refs ? "建议涉及" : "同队待更新"}</span></div>
                {!!role.files.length && <code>{role.files.join("、")}</code>}
                {refs?.map(item => <p key={key(item)}>{reference(item, titles)} · {item.check.action}</p>)}
              </li>;
            })}</ol>
          </section>;
        })}
      </div>
      {queue && <RefreshEstimate token={controls.token} workspace={controls.workspace}
        target={{ inbox: true, revisions: teams.map(({ team_id, revision }) => ({ team_id, revision })),
          accepted: acceptedTeams(plan) }}
        teams={teams.map(({ team_id, roles }) => ({ team_id, lanes: roles.map(({ agent_id, session_id }) => ({ agent_id, session_id })) }))} />}
      {queue && <p>估价和可选的账单核对覆盖整批。确认后只启动勾选的团队，沿用原任务和新版项目记忆。备注保留在本机。</p>}
    </>}
    {!!answers.length && <div className="msync-answer-plan">
      <strong><ChatBubbleIcon aria-hidden="true" /> 回到原回答起草</strong>
      <p>逐条核对原回答，由你编辑后发送。</p>
      {answers.map(item => <div key={key(item)}>
        <span>{reference(item, titles)} · {item.check.conversation} · {item.check.role}</span>
        {navigation && <button className="mu-link" type="button"
          disabled={pending || controls.disabled || navigation.busy || !!queue?.locked}
          aria-label={"去原回答 · " + reference(item, titles)} onClick={() => inspect(item)}>
          去原回答 <ArrowTopRightIcon aria-hidden="true" />
        </button>}
      </div>)}
    </div>}
    {!!skipped.length && <div className="msync-warn">
      <strong>已跳过</strong>
      {skipped.map(item => <p key={key(item)}>{reference(item, titles)} · {item.check.conversation} · {item.check.role} · {item.unavailable}</p>)}
    </div>}
  </>;
}

// The caller keys this disclosure to the exact filtered acceptances and
// queue epoch. Changing scope aborts the old request and retires its quote.
export function ReviewPreparation({ controls, selected, titles }: Props) {
  const { token, workspace, setChecking } = controls;
  const navigation = useContext(MemoryNavigation);
  const queue = useContext(QueueContext);
  const [plan, setPlan] = useState<ReviewPlan>();
  const [error, setError] = useState("");
  const [pending, setPending] = useState("");
  const request = useRef<AbortController | null>(null);
  const id = useId();
  const disabled = !!pending || controls.disabled || !!controls.editing || !!queue?.locked;
  const expanded = !!(plan || error || pending);
  useLayoutEffect(() => () => {
    if (request.current) {
      request.current.abort();
      request.current = null;
      setChecking(false);
    }
  }, [setChecking]);

  async function run(step?: PlanStep) {
    if (disabled || request.current || (step && !navigation)) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setPending(step ? "正在核对原回答…" : "正在核对采纳记录和团队交付…");
    setChecking(true);
    setError("");
    if (!step) setPlan(undefined);
    try {
      if (step && navigation) {
        await openReviewSource(token, workspace, step.check, step.request.pointer, navigation, signal);
      } else {
        const value = await loadReviewPlan(token, workspace, selected, signal);
        if (!signal.aborted) setPlan(value);
      }
    } catch (cause) {
      if (!signal.aborted) setError(errorText(cause) || "请刷新复核记录后重试。");
    } finally {
      if (request.current === controller) {
        request.current = null;
        setChecking(false);
        setPending("");
      }
    }
  }
  return <div className="msync-preparation">
    <div className="msync-line">
      <button type="button" className="mu-link" disabled={disabled} aria-controls={id} aria-expanded={expanded}
        onClick={() => { if (!expanded) void run(); else { setPlan(undefined); setError(""); } }}>
        <ListBulletIcon aria-hidden="true" />准备更新 · 已采纳 {selected.length} 条<ChevronRightIcon aria-hidden="true" />
      </button>
      {expanded ? <button className="mu-link" type="button" disabled={disabled} onClick={() => void run()}>
        <ReloadIcon aria-hidden="true" />重新核对范围</button> : <span>仅核对当前筛选结果</span>}
    </div>
    <div id={id} hidden={!expanded}>
      {pending && <p role="status">{pending}</p>}
      {error && <p className="msync-warn" role="alert">{error}</p>}
      {plan && <Scope plan={plan} titles={titles} controls={controls} pending={!!pending} inspect={step => void run(step)} />}
    </div>
  </div>;
}
