import * as Dialog from "@radix-ui/react-dialog";
import { Cross1Icon, ReloadIcon, ResumeIcon } from "@radix-ui/react-icons";
import { useLayoutEffect, useRef, useState } from "react";
import { errorText } from "./api";
import { budgetProgress } from "./budgetLimits";
import { keiChanged, readKei } from "./keiSync";
import { canCopy, createRecoveryProfile, previewRecovery, recoveryMembers, recoveryStamp,
  type RecoveryPlan, type RecoveryRequest } from "./laneRecovery";
import { modelChoices, modelRouteLabel, profileProblem, usableProfiles } from "./modelChoices";
import type { KeiConfig, ModelProfile, Team } from "./teamTypes";
import "./task-budget.css";
import "./team-recovery.css";

type Props = {
  token: string; workspace: string; team: Team; config?: KeiConfig; selected?: string;
  busy: boolean; toolbar?: boolean; configure: () => void;
  recover: (request: RecoveryRequest) => Promise<Team | undefined>;
};
type Snapshot = { plan: RecoveryPlan; stamp: string; revision?: string };

const canonical = (id: string) => id === "codex" ? "gpt" : id;

function Controls({ token, workspace, team, config, selected, busy, toolbar, configure, recover }: Props) {
  const [open, setOpen] = useState(false);
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [choices, setChoices] = useState(new Map<string, string>());
  const [keyLane, setKeyLane] = useState<string>();
  const [pending, setPending] = useState<"read" | "key" | "run">();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const active = useRef<AbortController | null>(null);
  const members = recoveryMembers(team);
  const failed = members.filter(a => a.status === "failed");
  const name = (id: string) => members.find(a => a.id === id)?.name || id;
  const stamp = recoveryStamp(team);
  const revision = config?.revision;
  const latest = useRef({ stamp, revision });
  useLayoutEffect(() => { latest.current = { stamp, revision }; });
  useLayoutEffect(() => () => active.current?.abort(), []);
  const locked = busy || !!pending;
  const saving = pending === "key" || pending === "run";
  const stale = snapshot && (snapshot.stamp !== stamp || snapshot.revision !== revision);
  const plan = !stale && snapshot?.plan;
  const lanes = plan ? plan.lanes.slice().sort((a, b) => Number(b.agent_id === selected) - Number(a.agent_id === selected)) : [];
  const period = team.usage_budget;
  const blocked = (plan && plan.blocked) || period?.blocked || (period?.in_flight ? "仍有未结算请求，请核对任务预算。" : "");
  const ready = usableProfiles(config);
  const resuming = new Set(lanes.map(lane => lane.agent_id));
  const rows = lanes.map(lane => {
    const member = members.find(a => a.id === lane.agent_id);
    const waitingFor = member?.depends_on.filter(id => resuming.has(id)).map(name) || [];
    const id = choices.get(lane.agent_id) || canonical(lane.profile_id);
    const options = modelChoices(ready.filter(p => !lane.requires_vision || p.vision), id);
    const source = config?.profiles.find(p => p.id === id);
    const available = options.some(p => p.id === id);
    const problem = !source ? "档案已移除" : lane.requires_vision && !source.vision ? "需支持视觉输入" :
      profileProblem(config?.profile_status?.[id]) || "档案未就绪";
    return { lane, id, source, options, available, problem, waitingFor };
  });
  const canRun = plan && revision && !blocked && !locked && !keyLane && !!rows.length && rows.every(r => r.available);

  function cancel() {
    active.current?.abort();
    active.current = null;
    setPending(undefined);
    setSnapshot(undefined);
    setKeyLane(undefined);
    setChoices(new Map());
    setNotice("");
    setError("");
  }

  async function inspect() {
    if (active.current || busy) return;
    cancel();
    const controller = new AbortController();
    active.current = controller;
    setPending("read");
    try {
      const plan = await previewRecovery(token, workspace, team, controller.signal);
      if (!controller.signal.aborted) setSnapshot({ plan, stamp, revision });
    } catch (e) {
      if (!controller.signal.aborted) setError(errorText(e));
    } finally {
      if (active.current === controller) { active.current = null; setPending(undefined); }
    }
  }

  function choose(agent: string, id: string) {
    setChoices(current => new Map(current).set(agent, id));
    setKeyLane(undefined);
    setNotice("");
  }

  async function copy(agent: string, source: ModelProfile) {
    const field = input.current;
    if (locked || active.current || !field || !field.value.trim() || !config || !plan || !revision || keyLane !== agent) return;
    const controller = new AbortController();
    active.current = controller;
    setPending("key"); setError(""); setNotice("");
    try {
      // The only copy in the UI is the password input. Clear it immediately,
      // even if saving fails. Never echo a credential endpoint's error text.
      const request = createRecoveryProfile(token, workspace, config, source, field.value.trim(), controller.signal);
      field.value = "";
      const saved = await request;
      if (controller.signal.aborted) return;
      if (latest.current.revision !== revision || latest.current.stamp !== stamp) {
        keiChanged(token);
        throw new Error();
      }
      keiChanged(token, saved.config);
      setSnapshot({ plan, stamp, revision: saved.config.revision });
      choose(agent, saved.profile_id);
      setNotice("已保存独立档案并选中。确认继续后才会应用到任务。");
    } catch {
      if (!controller.signal.aborted) {
        setKeyLane(undefined);
        setError("未能确认独立档案，请先检查 KEI API 中的模型档案和密钥。任务尚未继续。");
        void readKei(token, true).catch(() => {});
      }
    } finally {
      if (active.current === controller) { active.current = null; setPending(undefined); }
    }
  }

  async function submit() {
    if (!canRun || !plan || !revision || active.current) return;
    const controller = new AbortController();
    active.current = controller;
    setPending("run"); setNotice(""); setError("");
    try {
      const result = await recover({
        workspace, id: team.id, revision: plan.revision, config_revision: revision,
        changes: plan.lanes.flatMap(lane => {
          const id = choices.get(lane.agent_id);
          return !id || id === canonical(lane.profile_id) ? [] : [{ agent_id: lane.agent_id, profile_id: id }];
        }),
      });
      if (controller.signal.aborted) return;
      if (!result) throw new Error("没有收到继续执行的确认，请重新核对。");
      setOpen(false);
    } catch (e) {
      if (!controller.signal.aborted) {
        setError(errorText(e));
        setSnapshot(undefined);
        void readKei(token, true).catch(() => {});
      }
    } finally {
      if (active.current === controller) { active.current = null; setPending(undefined); }
    }
  }

  return <Dialog.Root open={open} onOpenChange={next => {
    if (saving && !next) return;
    setOpen(next);
    if (next) void inspect(); else cancel();
  }}>
    <Dialog.Trigger asChild>{toolbar
      ? <button type="button" className="aw-button primary" disabled={busy}>▶ 继续</button>
      : <button type="button" className="lr-trigger" disabled={busy}>
        <ResumeIcon aria-hidden="true" /><span>{selected && failed.some(a => a.id === selected)
          ? name(selected) + " 执行失败" : failed.length + " 个角色执行失败"}</span><strong>修复并继续</strong>
      </button>}</Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="tb-overlay" />
      <Dialog.Content className="tb-dialog lr-dialog" aria-busy={!!pending}>
        <header className="tb-line"><Dialog.Title>继续未完成的泳道</Dialog.Title>
          <Dialog.Close disabled={saving} aria-label="关闭续办窗口"><Cross1Icon /></Dialog.Close>
        </header>
        <Dialog.Description>{team.name} · 沿用原会话和工作文件。可直接重试，也可先更换模型档案。</Dialog.Description>
        {pending === "read" && <p role="status">正在核对分工…</p>}
        {error && <p role="alert">{error}</p>}
        {notice && <p role="status">{notice}</p>}
        {stale && <p role="alert">任务或模型设置已变更，请重新核对本次分工。</p>}
        {plan && <>
          {!!plan.retained.length && <p className="lr-retained">保留已完成的工作 · {plan.retained.map(name).join("、")}</p>}
          {period && <div className="lr-budget">任务预算 · {budgetProgress(period.limits, period)
            .map(row => (row.key === "max_requests" ? "请求" : row.key === "max_tokens" ? "Token " : "费用") + row.left).join(" · ")}</div>}
          {blocked && <p role="alert">{blocked}</p>}
          {!revision && <p role="alert">未读取到模型设置版本，请先检查 KEI API。</p>}
          {rows.map(({ lane, id, source, options, available, problem, waitingFor }) => {
            const label = name(lane.agent_id);
            const editing = keyLane === lane.agent_id;
            const canSave = source && config && revision && canCopy(source, config) && (!lane.requires_vision || source.vision);
            return <section className="lr-row" data-focus={selected === lane.agent_id} key={lane.agent_id}>
              <div className="tb-line"><b>{label}</b>
                <span>{lane.status === "failed" ? "执行失败" : lane.status === "pending" ? "待执行" : "已停止"}
                  {lane.requires_vision && " · 需要视觉输入"}</span></div>
              {!blocked && rows.length > 1 && <span className="lr-order">
                {waitingFor.length ? "等待 " + waitingFor.join("、") + " 交稿后继续" : "可优先执行"}
              </span>}
              <select value={id} disabled={locked || !!blocked || !!keyLane} aria-label={label + " 的模型档案"}
                onChange={e => choose(lane.agent_id, e.target.value)}>
                {!available && <option disabled value={id}>{id} · {problem}</option>}
                {options.map(p => <option value={p.id} key={p.id}>
                  {p.name || p.id} · {p.model} [{p.id}]{modelRouteLabel(p, ready).suffix}
                </option>)}
              </select>
              <div className="tb-line"><span className={available ? "" : "tb-warning"}>
                {available ? (id === canonical(lane.profile_id) ? "沿用原档案" : "原档案 " + lane.profile_id) : problem}
                {available && config?.profile_status?.[id] && (config.profile_status[id].key_source === "profile" ? " · 独立 Key" : " · 网关 Key")}
              </span>
              {canSave && !keyLane && !blocked && <button type="button" disabled={locked} aria-label={label + " 使用新 Key"}
                onClick={() => { setKeyLane(lane.agent_id); setError(""); setNotice(""); }}>使用新 Key</button>}</div>
              {editing && canSave && source && <form className="lr-key" onSubmit={e => { e.preventDefault(); void copy(lane.agent_id, source); }}>
                <label>KEI API Key<input required autoFocus ref={input} type="password" autoComplete="new-password"
                  disabled={locked} placeholder="粘贴新 Key" /></label>
                <p>将在本机新建一个所有项目都能使用的独立档案。原档案和网关密钥保持不变。关闭窗口后新档案仍会保留。</p>
                <div className="tb-line"><button type="button" disabled={locked} onClick={() => setKeyLane(undefined)}>取消</button>
                  <button type="submit" disabled={locked}>{pending === "key" ? "正在保存…" : "保存独立档案"}</button></div>
              </form>}
            </section>;
          })}
          {!blocked && <p>确认后在原会话开启新一轮请求，沿用现有预算。若上轮已发消息或提交文件，请先核对工具回执，避免重复操作。</p>}
        </>}
        <footer className="tb-line">
          <button type="button" disabled={locked || !!keyLane} onClick={() => { setOpen(false); cancel(); configure(); }}>从 KEI 导入或管理档案</button>
          {(!plan || blocked || error || !revision) && <button type="button" disabled={locked || !!(plan && keyLane)} onClick={() => void inspect()}>
            <ReloadIcon />重新核对
          </button>}
          {plan && !blocked && <button type="button" className="tb-primary" disabled={!canRun} onClick={() => void submit()}>
            {pending === "run" ? "正在继续…" : "确认继续 " + rows.length + " 个角色"}</button>}
        </footer>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

export function TeamRecovery(props: Props) {
  return <Controls {...props} key={JSON.stringify([props.token, props.workspace, props.team.id, props.selected])} />;
}
