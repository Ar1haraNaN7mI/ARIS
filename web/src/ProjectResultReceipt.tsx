import { memo } from "react";
import type { ResultSource } from "./types";
import "./project-results.css";

type ResultMeta = {
  result_id: string; team_id: string; team_name: string; agent_id: string; agent_name: string;
  session_id: string; turn_id: string; saved_at: string; files: string[]; reference_count?: number;
};

const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value);
const nonempty = (value: unknown): value is string => typeof value === "string" && !!value.trim();
function metadata(value: unknown): value is ResultMeta {
  return record(value) && [value.result_id, value.team_id, value.agent_id, value.session_id, value.turn_id].every(nonempty)
    && typeof value.team_name === "string" && typeof value.agent_name === "string"
    && nonempty(value.saved_at) && Number.isFinite(Date.parse(value.saved_at))
    && Array.isArray(value.files) && value.files.every(nonempty);
}

function sourceLink(ref: unknown) {
  if (!record(ref) || !nonempty(ref.url)) return;
  try {
    const url = new URL(ref.url);
    if (["http:", "https:"].includes(url.protocol) && !url.username && !url.password) return url.href;
  } catch { /* The original reference remains in the JSON. */ }
}

function Origin({ item }: { item: ResultMeta }) {
  return <div className="prr-origin">
    <strong title={item.team_id}>{item.team_name || item.team_id}</strong>
    <span title={item.agent_id}>{item.agent_name || item.agent_id}</span>
    <time dateTime={item.saved_at} title={item.saved_at}>{new Date(item.saved_at).toLocaleString("zh-CN")}</time>
  </div>;
}

export function samePublication(item: unknown, expected: ResultSource) {
  return metadata(item) && item.result_id === expected.result_id &&
    item.team_id === expected.team_id && item.team_name === expected.team_name &&
    item.agent_id === expected.agent_id && item.agent_name === expected.agent_name &&
    item.session_id === expected.session_id && item.turn_id === expected.turn_id &&
    item.saved_at === expected.saved_at && item.files.length === expected.files.length &&
    item.files.every((path, i) => path === expected.files[i]);
}

export function projection(payload: unknown, args: unknown, expected?: ResultSource) {
  if (!record(payload) || !record(args) || (payload.action !== undefined && payload.action !== args.action)) return;
  const { result, results, files, text, references } = payload;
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
  if (args.action !== "read" || !metadata(result) || result.result_id !== args.result_id
    || typeof text !== "string" || !Array.isArray(files) || !Array.isArray(references)
    || (!text.trim() && !files.length) || files.length !== result.files.length
    || !files.every(file => record(file) && nonempty(file.path) && typeof file.text === "string" && nonempty(file.sha256))) return;
  const paths = new Set(files.map(file => file.path));
  if (paths.size !== files.length || !result.files.every(path => paths.delete(path))) return;
  if (expected && (files.some(file => file.truncated || file.error || file.ok === false) ||
      [text, ...files.map(file => file.text)].some(value => /\0|\[(?:compact result )?truncated\]/.test(value)))) return;
  const links = [...new Set(references.map(sourceLink).filter(nonempty))];
  return <>
    <strong>已读取项目成果</strong>
    <Origin item={result} />
    {text.trim() && <details><summary>成果原文</summary><pre>{text}</pre></details>}
    {files.map(file => <details key={file.path}>
      <summary>文件 · {file.path}</summary><pre>{file.text}</pre>
    </details>)}
    {!!links.length && <div className="prr-links">资料来源
      {links.map(href => <a key={href} target="_blank" rel="noopener noreferrer" href={href}>{href}</a>)}
    </div>}
  </>;
}

// Previews and orphan results are never proof a requested snapshot was read.
// Keep the exact wire body for inspection, including unrecognised versions.
export const ProjectResultReceipt = memo(function ProjectResultReceipt({ args, ok, content }: {
  args?: unknown; ok?: boolean; content?: string;
}) {
  let view;
  if (ok === true && content) {
    try { view = projection(JSON.parse(content), args); } catch { /* raw response below */ }
  }
  if (!view) return <pre>{content || "工具返回了空内容。"}</pre>;
  return <div className="project-result-receipt">
    {view}
    <details><summary>原始 JSON</summary><pre>{content}</pre></details>
  </div>;
});
