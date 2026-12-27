import { CheckCircledIcon, ChevronRightIcon, Pencil1Icon, ResetIcon, StarIcon } from "@radix-ui/react-icons";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { errorText, rpc } from "./api";
import { categories, upstream } from "./ModelChoiceEvidence";
import type { Partner, TaskCategory, Team, TeamAgent } from "./teamTypes";
import "./delivery-feedback.css";

type Props = {
  team: Team; agent: TeamAgent; token: string; workspace?: string; disabled?: boolean;
};
type Target = {
  workspace: string; id: string; agent_id: string; session_id: string; run_id: string;
};
type Rating = "adopted" | "revise" | null;
type Snapshot = Target & {
  available: boolean; enabled: boolean; reason?: string; revision?: string; token?: string | null;
  rating?: Rating; category?: TaskCategory; model?: string; turn_id?: string;
  inputs?: Partner[];
};

export function DeliveryFeedback({ team, agent, token, workspace, disabled }: Props) {
  if (!token || !workspace || team.archived || team.status !== "completed" || agent.status !== "completed" ||
    !team.id || !agent.id || !agent.session_id || !agent.run_id || team.admin?.session_id === agent.session_id) return null;
  const candidates = team.agents.filter(row => row.id === agent.id || row.session_id === agent.session_id);
  const owner = candidates[0];
  if (candidates.length !== 1 || owner.id !== agent.id || owner.session_id !== agent.session_id ||
    owner.run_id !== agent.run_id || owner.status !== "completed") return null;
  const target = { workspace, id: team.id, agent_id: agent.id, session_id: agent.session_id, run_id: agent.run_id };
  return <Panel key={JSON.stringify([token, target])} token={token} target={target} name={owner.name} disabled={disabled} />;
}

function matches(data: Snapshot, target: Target) {
  return data?.workspace === target.workspace && data.id === target.id && data.agent_id === target.agent_id &&
    data.session_id === target.session_id && data.run_id === target.run_id &&
    typeof data.available === "boolean" && typeof data.enabled === "boolean" &&
    (!data.available || (
      !!data.revision?.trim() && (data.token == null || !!data.token.trim()) &&
      (data.rating == null || (!!data.token && (data.rating === "adopted" || data.rating === "revise")))
    ));
}

function Panel({ token, target, name, disabled }: {
  token: string; target: Target; name: string; disabled?: boolean;
}) {
  const id = useId();
  const request = useRef<AbortController | null>(null);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState<"read" | "write">();
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  useLayoutEffect(() => () => request.current?.abort(), []);

  // Reads happen only on an explicit open or retry. A failed save may have
  // reached the server, so reload the revision before allowing another write.
  async function load(rating?: Rating) {
    if (request.current || disabled) return;
    const write = rating !== undefined;
    if (write && (!snapshot?.available || (!snapshot.enabled && rating !== null) ||
      (snapshot.rating ?? null) === rating)) return;
    const controller = new AbortController();
    request.current = controller;
    setBusy(write ? "write" : "read");
    setError(""); setNotice("");
    if (!write) setSnapshot(undefined);
    try {
      const params = write ? { ...target, revision: snapshot!.revision, expected: snapshot!.token ?? null, rating } : target;
      const data = await rpc<Snapshot>(token, "teams/feedback", params, controller.signal);
      if (controller.signal.aborted) return;
      if (!matches(data, target) || (write && data.available &&
          (data.revision !== snapshot!.revision || data.turn_id !== snapshot!.turn_id || (data.rating ?? null) !== rating)))
        throw new Error("交付记录已变化，请重新读取评价。");
      setSnapshot(data);
      if (write && data.available) setNotice(rating === null ? "已撤销评价" : rating === "adopted" ? "已标记为采纳" : "已标记为需返工");
    } catch (failure) {
      if (controller.signal.aborted) return;
      setSnapshot(undefined);
      setError(errorText(failure) || "读取评价失败，请重试。");
    } finally {
      if (request.current === controller) {
        request.current = null;
        setBusy(undefined);
      }
    }
  }
  function toggle() {
    if (open) {
      request.current?.abort();
      request.current = null;
      setBusy(undefined);
    } else void load();
    setOpen(!open);
  }
  const category = snapshot?.category && Object.hasOwn(categories, snapshot.category) && categories[snapshot.category];
  const rating = snapshot?.rating;
  const inputs = upstream(snapshot?.inputs);
  return <div className="df-feedback" data-open={open}>
    <button type="button" className="df-toggle" aria-expanded={open} aria-controls={open ? id : undefined}
      aria-label="评价交付" disabled={disabled || busy === "write"} onClick={toggle}>
      <StarIcon aria-hidden="true" />评价交付<ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <section id={id} className="df-panel" aria-label="本轮交付评价">
      {busy === "read" && <span role="status">正在核对交付…</span>}
      {error && <span role="alert">{error}</span>}
      {snapshot && !snapshot.available && <span role="status">{snapshot.reason || "这轮交付暂时无法评价。"}</span>}
      {(error || (snapshot && !snapshot.available)) &&
        <button type="button" disabled={disabled || !!busy} onClick={() => void load()}>重新读取</button>}
      {snapshot?.available && <>
        <div className="df-scope"><strong>{name}</strong>{category && <span>{category}</span>}
          {snapshot.model && <span>{snapshot.model}</span>}</div>
        {inputs && <div>直接上游 · {inputs.label}</div>}
        <div className="df-actions">
          <button type="button" aria-pressed={rating === "adopted"}
            disabled={disabled || !!busy || !snapshot.enabled || rating === "adopted"} onClick={() => void load("adopted")}>
            <CheckCircledIcon aria-hidden="true" />采纳
          </button>
          <button type="button" aria-pressed={rating === "revise"}
            disabled={disabled || !!busy || !snapshot.enabled || rating === "revise"} onClick={() => void load("revise")}>
            <Pencil1Icon aria-hidden="true" />需返工
          </button>
          {rating && <button type="button" disabled={disabled || !!busy} onClick={() => void load(null)}>
            <ResetIcon aria-hidden="true" />撤销评价
          </button>}
          <span role="status">{busy === "write" ? "正在保存…" : notice}</span>
        </div>
        <p>{inputs && "本次只评价接收这些成果后交付的内容。"}{snapshot.enabled
          ? "该角色本轮的回复和文件共用一次评价，供本项目自动选模参考。标记「需返工」不会启动任务。"
          : snapshot.reason || "项目学习已关闭，暂停记录新评价。"}</p>
      </>}
    </section>}
  </div>;
}
