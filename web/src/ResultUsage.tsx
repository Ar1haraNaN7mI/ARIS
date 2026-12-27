import { useState } from "react";
import { BarChartIcon, ChevronRightIcon } from "@radix-ui/react-icons";
import { TurnUsage } from "./TurnUsage";
import { CheckedReads, type ReadPair } from "./ResultReplies";

type Turn = { session_id: string; turn_id: string };
type Item = Turn & { label: string };

function pair(before: Turn, after?: Turn, writer = true): Item[] {
  const both = after && after.turn_id !== before.turn_id;
  const items: Item[] = [{ ...before, label: !writer ? "当时读取" : both ? "原稿交付" : "原稿与当前稿 · 同一交付轮次" }];
  if (both) items.push({ ...after, label: writer ? "当前稿交付" : "后续读取" });
  return items;
}

export default function ResultUsage(props: ReadPair) {
  const { original, current, reader, reread, ...scope } = props;
  const [role, setRole] = useState<"author" | "reader">();
  return <div className="cu-usage prc-usage">
    <div className="cu-toolbar">
      <button className="cu-toggle" type="button" aria-expanded={role === "author"}
        onClick={() => setRole(role === "author" ? undefined : "author")}>
        <BarChartIcon aria-hidden="true" />交付轮次用量<ChevronRightIcon aria-hidden="true" />
      </button>
      <button className="cu-toggle" type="button" aria-expanded={role === "reader"}
        onClick={() => setRole(role === "reader" ? undefined : "reader")}>
        <BarChartIcon aria-hidden="true" />读取轮次用量<ChevronRightIcon aria-hidden="true" />
      </button>
    </div>
    {role === "author" && <TurnUsage {...scope} items={pair(original.result, current?.result)} />}
    {role === "reader" && <CheckedReads target={props}>{() =>
      <TurnUsage {...scope} items={pair(reader, reread && { session_id: reader.session_id, turn_id: reread.turn_id }, false)} />
    }</CheckedReads>}
  </div>;
}
