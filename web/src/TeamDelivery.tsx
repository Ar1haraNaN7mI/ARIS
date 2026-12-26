import { useEffect, useState } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { errorText, rpc } from "./api";
import { HtmlArtifactPreview } from "./HtmlArtifactPreview";
import { MemoryReferences } from "./MemoryReferences";
import type { Team } from "./teamTypes";
import type { MemoryReference } from "./types";

type Artifact = { path: string; text: string; sha256: string; size_bytes: number };
type Delivery = {
  agent_id: string; run_id?: string; status: string; stale: boolean; text: string; artifacts: Artifact[];
  session_id?: string; memory_references?: MemoryReference[];
  sources: { agent_id: string; artifacts?: Artifact[] }[]; tunnel_ids: string[];
};

type Props = { team: Team; token: string; workspace?: string; onOpenTunnel: (id: string) => void };

export function TeamDelivery(props: Props) {
  const { team, token, workspace } = props;
  const author = team.agents.find((agent) => agent.delivery === "final");
  const scope = JSON.stringify([token, workspace, team.id, team.status, author?.id, author?.session_id, author?.run_id, author?.status]);
  return <DeliverySnapshot key={scope} {...props} />;
}

function DeliverySnapshot({ team, token, workspace, onOpenTunnel }: Props) {
  const [delivery, setDelivery] = useState<Delivery | null>();
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [path, setPath] = useState("");
  const [copied, setCopied] = useState("");
  const author = team.agents.find((agent) => agent.delivery === "final");
  useEffect(() => {
    const abort = new AbortController();
    setDelivery(undefined); setError(""); setCopied(""); setPath("");
    void rpc<{ delivery: Delivery | null }>(token, "teams/deliverable", { id: team.id }, abort.signal).then((value) => {
      if (abort.signal.aborted) return;
      const draft = value.delivery;
      if (draft && (draft.agent_id !== author?.id ||
          (draft.session_id && author.session_id && draft.session_id !== author.session_id) ||
          (draft.run_id && author.run_id && draft.run_id !== author.run_id)))
        throw new Error("汇总会话已变化，请重新读取最终交付。");
      setDelivery(draft);
    }).catch((err) => { if (!abort.signal.aborted) setError(errorText(err)); });
    return () => abort.abort();
  }, [team.id, author?.id, author?.session_id, author?.run_id, token, retry]);
  if (error) return <p className="lp-delivery-notice" role="alert">{error} <button onClick={() => setRetry((n) => n + 1)}>重试</button></p>;
  if (!delivery || delivery.stale || delivery.status !== "completed") {
    const status = delivery?.status || author?.status;
    return <p className="lp-delivery-notice" role="status">{delivery === undefined ? "正在读取最终交付…" : delivery?.stale ? "依据已更新，请在汇总角色的会话中更新最终稿。" : status === "failed" || status === "cancelled" ? "这次汇总没有完成。可以打开汇总角色的会话继续。" : "等待汇总角色完成本轮交付。"}</p>;
  }
  const actors = new Map(team.agents.map((a) => [a.id, a.name]));
  const artifacts = new Map<string, Artifact & { author: string }>();
  for (const file of delivery.artifacts) artifacts.set(file.path, { ...file, author: delivery.agent_id });
  for (const source of delivery.sources) {
    for (const file of source.artifacts || []) {
      if (!artifacts.has(file.path)) artifacts.set(file.path, { ...file, author: source.agent_id });
    }
  }
  const chatDraft = !delivery.artifacts.length && !!delivery.text.trim();
  const selected = artifacts.get(path) || (chatDraft ? undefined : artifacts.values().next().value);
  const content = selected?.text ?? delivery.text;
  const byline = selected?.author || delivery.agent_id;
  const copy = async () => {
    try { await navigator.clipboard.writeText(content); setCopied("已复制"); }
    catch { setCopied("复制失败，请选中正文复制"); }
  };
  return <section className="lp-final" aria-label="最终交付" data-delivery-run={delivery.run_id}>
    <header><div><small>{actors.get(byline) || byline} · {byline === delivery.agent_id ? "最终交付" : "研究依据"}</small><h2>{selected?.path.split("/").at(-1) || "最终稿"}</h2></div>
      <button className="aw-button" onClick={() => void copy()}>{copied || "复制正文"}</button></header>
    {artifacts.size + Number(chatDraft) > 1 && <nav aria-label="交付文件">
      {chatDraft && <button aria-pressed={!selected} onClick={() => { setPath(""); setCopied(""); }}>最终稿</button>}
      {Array.from(artifacts.values(), (file) =>
      <button key={file.path} title={file.path} aria-pressed={file.path === selected?.path} onClick={() => { setPath(file.path); setCopied(""); }}>{file.path.split("/").at(-1)}</button>
    )}</nav>}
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
