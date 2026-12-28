import { useMemo } from "react";
import { GroupedTurnUsage } from "./GroupedTurnUsage";
import { editionTurns } from "./editionUsageModel";
import type { ResultThread } from "./resultThreadModel";

type Props = {
  token: string; workspace: string; threads: ResultThread[]; incomplete: boolean; disabled?: boolean;
};

export function EditionUsage({ threads, ...props }: Props) {
  const turns = useMemo(() => editionTurns(threads), [threads]);
  if (!turns?.length) return null;
  const key = JSON.stringify(threads.map(t => [t.id, t.binding.result_id, t.binding.published_turn, t.messages.at(-1)?.id]));
  return <GroupedTurnUsage key={key} {...props} turns={turns} groupBySpeaker label="本稿协商用量"
    description="按会话和轮次统计全部请求，同轮多条消息只算一次。已排除原稿发布轮次。" />;
}
