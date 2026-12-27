import { memo } from "react";
import type { ResultSource } from "./types";
import "./project-results.css";

import { ResultComparison } from "./ResultComparison";
import { metadata, nonempty, record, sourceLink, samePublication, documentBody, type ResultMeta, type Reader } from "./resultDocument";

function Origin({ item }: { item: ResultMeta }) {
  return <div className="prr-origin">
    <strong title={item.team_id}>{item.team_name || item.team_id}</strong>
    <span title={item.agent_id}>{item.agent_name || item.agent_id}</span>
    <time dateTime={item.saved_at} title={item.saved_at}>{new Date(item.saved_at).toLocaleString("zh-CN")}</time>
  </div>;
}

export function projection(payload: unknown, args: unknown, expected?: ResultSource, reader?: Reader) {
  if (!record(payload) || !record(args) || (payload.action !== undefined && payload.action !== args.action)) return;
  const { result, results } = payload;
  if (expected && (payload.action !== "read" || args.action !== "read" || payload.truncated || payload.error ||
      payload.ok === false || !samePublication(result, expected))) return;
  if (args.action === "search" && Array.isArray(results) && results.every(metadata)) {
    return <>
      <strong>找到 {results.length} 项候选成果</strong>
      {payload.incomplete === true && <div>部分记录未能读取。</div>}
      {nonempty(payload.hint) && <div>{payload.hint}</div>}
      {results.map((item, i) => <div className="prr-match" key={i}>
        <Origin item={item} />
        {!!item.files.length && <div>{item.files.join(" · ")}</div>}
        {Number.isSafeInteger(item.reference_count) && !!item.reference_count && item.reference_count > 0 &&
          <div>资料来源 {item.reference_count} 条</div>}
      </div>)}
    </>;
  }
  if (args.action !== "read") return;
  const body = documentBody(payload, !!expected);
  if (!body || body.result.result_id !== args.result_id) return;
  const { text, files, references } = body;
  const links = [...new Set(references.map(sourceLink).filter(nonempty))];
  return <>
    <strong>已读取项目成果</strong>
    <Origin item={body.result} />
    {text.trim() && <details><summary>成果原文</summary><pre>{text}</pre></details>}
    {files.map(file => <details key={file.path}>
      <summary>文件 · {file.path}</summary><pre>{file.text}</pre>
    </details>)}
    {!!links.length && <div className="prr-links">资料来源
      {links.map(href => <a key={href} target="_blank" rel="noopener noreferrer" href={href}>{href}</a>)}
    </div>}
    {reader?.turnId && <ResultComparison reader={reader} payload={payload} />}
  </>;
}

// Previews and orphan results are never proof a requested snapshot was read.
// Keep the exact wire body for inspection, including unrecognised versions.
export const ProjectResultReceipt = memo(function ProjectResultReceipt({ args, ok, content, ...reader }: Reader & {
  args?: unknown; ok?: boolean; content?: string;
}) {
  let view;
  if (ok === true && content) {
    try { view = projection(JSON.parse(content), args, undefined, reader); } catch { /* raw response below */ }
  }
  if (!view) return <pre>{content || "工具返回了空内容。"}</pre>;
  return <div className="project-result-receipt">
    {view}
    <details><summary>原始 JSON</summary><pre>{content}</pre></details>
  </div>;
});
