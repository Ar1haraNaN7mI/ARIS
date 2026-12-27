import { ChevronRightIcon, Link2Icon } from "@radix-ui/react-icons";
import type { ReactNode } from "react";
import type { ResultSource } from "./types";
import "./memory-result-sources.css";

// The relation describes the publication that was read, never a direct
// citation or search by the current author.
const relations = { cited: "原团队明确引用", searched: "原团队检索命中", result: "原团队也读取了相关成果" };
const date = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });

export function matchesResultSource(sources: ResultSource[] | undefined, term: string) {
  return sources?.some(source => [
    source.team_name, source.team_id, source.agent_name, source.agent_id, source.result_id,
    source.session_id, source.turn_id, ...source.files,
  ].some(value => value.toLocaleLowerCase().includes(term)));
}

export function MemoryResultSources({ sources, version, preview }: {
  sources?: ResultSource[]; version?: number; preview?: (source: ResultSource) => ReactNode;
}) {
  if (!sources?.length) return null;
  return <details className="memory-result-sources">
    <summary aria-label={version ? `v${version} 经项目成果 · ${sources.length} 份` : undefined}>
      <Link2Icon aria-hidden="true" />经项目成果 · {sources.length} 份
      <ChevronRightIcon aria-hidden="true" /></summary>
    {sources.map(source => {
      const saved = new Date(source.saved_at);
      return <div key={JSON.stringify([source.team_id, source.session_id, source.turn_id, source.result_id])}>
        <strong>{source.team_name || source.team_id} · {source.agent_name || source.agent_id}</strong>
        <div>{relations[source.relation]} · <time dateTime={source.saved_at} title={source.saved_at}>
          {Number.isFinite(saved.getTime()) ? date.format(saved) : source.saved_at}</time></div>
        {!!source.files.length && <div>文件 · {source.files.join("、")}</div>}
        {preview?.(source)}
        <details><summary aria-label={`来源编号 · ${source.team_name || source.team_id} · ${source.agent_name || source.agent_id}`}>来源编号</summary>
          <div>成果 <code>{source.result_id}</code></div>
          <div>团队 <code>{source.team_id}</code> · 角色 <code>{source.agent_id}</code></div>
          <div>会话 <code>{source.session_id}</code> · 轮次 <code>{source.turn_id}</code></div>
        </details>
      </div>;
    })}
  </details>;
}
