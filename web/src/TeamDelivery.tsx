import { useEffect, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { errorText, rpc } from "./api";
import { HtmlArtifactPreview } from "./HtmlArtifactPreview";
import { MemoryReferences } from "./MemoryReferences";
import { DeliveryDependencies } from "./DeliveryDependencies";
import { DeliveryFeedback } from "./DeliveryFeedback";
import { ResultReaders } from "./ResultReaders";
import type { ImpactControls } from "./useDeliveryImpact";
import type { Team } from "./teamTypes";
import type { MemoryReference } from "./types";

type Artifact = { path: string; text: string; sha256: string; size_bytes: number };
type Delivery = {
  agent_id: string; run_id?: string; status: string; stale: boolean; text: string; artifacts: Artifact[];
  session_id?: string; memory_references?: MemoryReference[];
  sources: { agent_id: string; artifacts?: Artifact[] }[]; tunnel_ids: string[];
};

type Props = {
  team: Team; token: string; workspace?: string; impact?: ImpactControls;
  feedbackDisabled?: boolean;
  onOpenTunnel: (id: string) => void;
  onPrepareRevision?: (text: string) => void;
};

export function TeamDelivery(props: Props) {
  const { team, token, workspace } = props;
  const author = team.agents.find((agent) => agent.delivery === "final");
  const scope = JSON.stringify([token, workspace, team.id, team.status, author?.id, author?.session_id, author?.run_id, author?.status, props.impact?.key]);
  return <DeliverySnapshot key={scope} {...props} />;
}

function DeliverySnapshot({ team, token, workspace, impact, onOpenTunnel, onPrepareRevision, feedbackDisabled }: Props) {
  const [delivery, setDelivery] = useState<Delivery | null>();
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [path, setPath] = useState("");
  const [copied, setCopied] = useState("");
  const author = team.agents.find((agent) => agent.delivery === "final");
  useEffect(() => {
    if (impact?.active) return;
    const abort = new AbortController();
    setDelivery(undefined); setError(""); setCopied(""); setPath("");
    void rpc<{ delivery: Delivery | null }>(token, "teams/deliverable", { id: team.id }, abort.signal).then((value) => {
      if (abort.signal.aborted) return;
      const draft = value.delivery;
      if (draft && (draft.agent_id !== author?.id ||
          (draft.session_id && author.session_id && draft.session_id !== author.session_id) ||
          (!draft.stale && draft.run_id && author.run_id && draft.run_id !== author.run_id)))
        throw new Error("汇总会话已变化，请重新读取最终交付。");
      setDelivery(draft);
    }).catch((err) => { if (!abort.signal.aborted) setError(errorText(err)); });
    return () => abort.abort();
  }, [team.id, author?.id, author?.session_id, author?.run_id, token, retry, impact?.active]);
  const owner = impact?.report?.lanes.find(lane => lane.agent_id === author?.id);
  const stale = delivery?.stale || owner?.status === "affected";
  const dependencies = impact && <DeliveryDependencies controls={impact} stale={stale} />;
  if (error || !delivery || stale || delivery.status !== "completed" || (impact && (owner?.status !== "current" || impact.phase))) {
    const status = delivery?.status || author?.status;
    const notice = impact?.active || impact?.phase === "accepted" || impact?.phase === "sending" ? "团队正在更新交付。"
      : stale ? "最终稿已过期，请先核对交付依赖。"
      : impact?.error || owner?.status === "unverified" ? "最终稿的依据尚未核实。"
      : delivery === undefined || (impact && !owner) ? "正在读取最终交付…"
      : status === "failed" || status === "cancelled" ? "这次汇总没有完成。可以打开汇总角色的会话继续。"
      : owner?.status === "unpublished" ? "汇总角色尚未发布本轮交付。"
      : "等待汇总角色完成本轮交付。";
    return <section className="lp-final" aria-label="最终交付">
      {error ? <p className="lp-delivery-notice" role="alert">{error} <button onClick={impact?.reload ?? (() => setRetry(n => n + 1))}>重试</button></p>
        : <p className="lp-delivery-notice" role="status">{notice}{" "}
          {impact && author && (impact.report || impact.active) &&
            <button className="aw-button" onClick={() => impact.openAgent(author.id)}>查看汇总会话</button>}
        </p>}
      {dependencies}
    </section>;
  }
  const actors = new Map(team.agents.map((a) => [a.id, a.name]));
  const artifacts = new Map<string, Artifact & { author: string; source?: boolean }>();
  for (const file of delivery.artifacts) artifacts.set(file.path, { ...file, author: delivery.agent_id });
  for (const source of delivery.sources) {
    for (const file of source.artifacts || []) {
      if (!artifacts.has(file.path)) artifacts.set(file.path, { ...file, author: source.agent_id, source: true });
    }
  }
  const chatDraft = !delivery.artifacts.length && !!delivery.text.trim();
  const selected = artifacts.get(path) || (chatDraft ? undefined : artifacts.values().next().value);
  const content = selected?.text ?? delivery.text;
  const byline = selected ? selected.author : delivery.agent_id;
  const authored = !selected?.source && byline === delivery.agent_id;
  const canRevise = onPrepareRevision && team.status === "completed" && !team.archived &&
    authored && content.trim() && author?.run_id && author.run_id === delivery.run_id;
  const copy = async () => {
    try { await navigator.clipboard.writeText(content); setCopied("已复制"); }
    catch { setCopied("复制失败，请选中正文复制"); }
  };
  return <section className="lp-final" aria-label="最终交付" data-delivery-run={delivery.run_id}>
    <header><div><small>{actors.get(byline) || byline} · {authored ? "最终交付" : "研究依据"}</small><h2>{selected?.path.split("/").at(-1) || "最终稿"}</h2></div>
      {canRevise && <button type="button" className="aw-button" title="返回对话填写修改要求，发送后由 ARIS 安排分工"
        onClick={() => onPrepareRevision?.(`请在现有终稿${selected ? "「" + selected.path + "」" : ""}基础上修改，沿用仍有效的资料，只更新受影响的部分。\n`)}>继续改稿</button>}
      <button className="aw-button" onClick={() => void copy()}>{copied || "复制正文"}</button></header>
    {dependencies}
    {artifacts.size + Number(chatDraft) > 1 && <nav aria-label="交付文件">
      {chatDraft && <button aria-pressed={!selected} onClick={() => { setPath(""); setCopied(""); }}>最终稿</button>}
      {Array.from(artifacts.values(), (file) =>
      <button key={file.path} title={file.path} aria-pressed={file.path === selected?.path} onClick={() => { setPath(file.path); setCopied(""); }}>{file.path.split("/").at(-1)}</button>
    )}</nav>}
    {authored && !!content.trim() && author && author.run_id === delivery.run_id &&
      author.session_id === delivery.session_id && <div className="rr-delivery-actions">
        <DeliveryFeedback team={team} token={token} workspace={workspace} agent={author} disabled={feedbackDisabled} />
        <ResultReaders team={team} token={token} workspace={workspace} agent={author} disabled={feedbackDisabled} />
      </div>}
    {selected && /\.html?$/i.test(selected.path)
      ? <HtmlArtifactPreview key={selected.path} name={selected.path} content={content} />
      : <article className="message-body">
          <Markdown remarkPlugins={[remarkGfm]} components={{ a: (props) => <a {...props} target="_blank" rel="noreferrer noopener" /> }}>{content}</Markdown>
          {chatDraft && !selected && !!delivery.memory_references?.length &&
            <MemoryReferences token={token} workspace={workspace} references={delivery.memory_references} />}
        </article>}
    {!!delivery.tunnel_ids.length && <footer>{delivery.tunnel_ids.map((id) => {
      const tunnel = team.tunnels?.find((t) => t.id === id);
      return tunnel && <button className="aw-button" key={id} onClick={() => onOpenTunnel(id)}>查看协商 · {tunnel.topic}</button>;
    })}</footer>}
  </section>;
}
