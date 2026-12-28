import { useState } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import { Difference } from "./MemoryDifference";
import { authorTurn, byline, type ProposalVersion } from "./memoryOrigins";
import { MemoryTurnReceipts } from "./MemoryTurnReceipts";
import type { Entry } from "./ProjectMemory";
import { ProposalReviews, type DraftScope } from "./ProposalReviews";
import "./memory-proposals.css";

export type TextFields = Pick<Entry, "title" | "content">;
export const fields = { title: "标题", content: "内容" };
const time = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "medium" });

export function Submission({ version, scope }: { version: ProposalVersion; scope?: DraftScope }) {
  const date = new Date(version.updated_at);
  const turn = scope && authorTurn(version.actor, true);
  return <><span className="mp-credit">{byline(version.actor)} · <time dateTime={version.updated_at}>
    {Number.isFinite(date.getTime()) ? time.format(date) : version.updated_at}
  </time></span>
    {scope && <ProposalReviews version={version} scope={scope} />}
    {scope && turn && <MemoryTurnReceipts key={version.version} {...scope} {...turn}
      proposalRef={{ id: scope.proposalId, version: version.version }}
      draftNumber={version.version} updatedAt={version.updated_at} />}
  </>;
}

export function ProposalComparison({ before, after, labels }: {
  before: TextFields; after: TextFields; labels: [string, string];
}) {
  return <div className="mp-comparison">
    {(["title", "content"] as const).map(key => before[key] === after[key]
      ? <div key={key}><small>{fields[key]}相同</small><p>{after[key]}</p></div>
      : <Difference key={key} field={fields[key]} before={before[key]} after={after[key]} labels={labels} />)}
  </div>;
}

export function ProposalHistory({ versions, baseline, label, scope }: {
  versions: ProposalVersion[]; baseline: TextFields; label: string; scope?: DraftScope;
}) {
  const [open, setOpen] = useState(false);
  const [index, setIndex] = useState(0);
  const [previous, setPrevious] = useState(false);
  const version = versions[index] ?? versions[0];
  const older = versions[index + 1];
  const from = older?.branch || "";
  const to = version?.branch || "";
  const comparePrevious = previous && older;
  if (!version) return null;
  return <div className="mp-history">
    <button className="mi-toggle" type="button" aria-expanded={open} onClick={() => setOpen(!open)}>
      查看方案修改记录 <span>{versions.length} 稿</span><ChevronRightIcon aria-hidden="true" />
    </button>
    {open && <>
      <div className="mp-tools">
        <select className="sc-input" aria-label="选择方案稿次" value={index}
          onChange={event => setIndex(Number(event.currentTarget.value))}>
          {versions.map((item, i) => <option key={item.version} value={i}>
            第 {item.version} 稿 · {byline(item.actor)}{item.branch && " · " + item.branch}
          </option>)}
        </select>
        {older && <button type="button" className="sc-button" onClick={() => setPrevious(!previous)}>
          {previous ? "对照" + label : "对照上一稿"}
        </button>}
      </div>
      <Submission version={version} scope={index > 0 ? scope : undefined} />
      {(from || to) && <span className="mp-move">
        {older && from !== to
          ? from && to ? "分支变更 · 「" + from + "」 → 「" + to + "」"
            : from ? "移出分支「" + from + "」" : "加入分支「" + to + "」"
          : "所属分支 · " + to}
      </span>}
      <ProposalComparison before={comparePrevious || baseline} after={version}
        labels={[comparePrevious ? "第 " + older.version + " 稿" : label, "第 " + version.version + " 稿"]} />
    </>}
  </div>;
}
