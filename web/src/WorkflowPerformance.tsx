import { qualitySnapshot } from "./ModelChoiceEvidence";
import { duration, efficiencySnapshot } from "./PartnerEfficiency";
import { upperPrice } from "./publicPrice";
import type { WorkflowGroup, WorkflowMode } from "./teamTypes";
import type { WorkflowSnapshot } from "./WorkflowExperience";

const labels = { solo: "独立执行", serial: "串行执行", parallel: "实际并行" };

// An execution mode is a disjoint subset of one graph's rated teams.
// A graph with independent roles can also run serially under a slot limit.
export function executionModes(group: WorkflowGroup, path: WorkflowSnapshot) {
  const modes = group.modes;
  const rows = [];
  if (!Array.isArray(modes) || !modes.length || modes.length > 2) return [];
  const seen = new Set<WorkflowMode["mode"]>();
  let adopted = group.adopted;
  let revise = group.revise;
  for (const entry of modes) {
    const counts = qualitySnapshot(entry);
    if (!counts || typeof entry.mode !== "string" || !Object.hasOwn(labels, entry.mode) || seen.has(entry.mode) ||
        (entry.mode === "solo") !== (path.nodes.length === 1) ||
        (entry.mode === "parallel" && !path.waves.some(w => w.length > 1))) return [];
    const metrics = efficiencySnapshot({ ...entry, samples: counts.total }, group.adopted + group.revise);
    if (!metrics || metrics.median_requests < path.nodes.length ||
        counts.adopted > adopted || counts.revise > revise) return [];
    adopted -= counts.adopted;
    revise -= counts.revise;
    seen.add(entry.mode);
    rows.push({ mode: entry.mode, ...counts, ...metrics, preferred: entry.preferred === true });
  }
  return rows.sort((a, b) => a.mode.localeCompare(b.mode));
}

type Graph = { path: WorkflowSnapshot; modes: ReturnType<typeof executionModes> };
type Measurement = Graph["modes"][number] & { path: WorkflowSnapshot; index: number };

// Never derive a preference in the browser. A marked row must still have
// a comparable alternative after rejecting stale or malformed groups.
function recommendation(rows: Measurement[]) {
  const marked = rows.filter(row => row.preferred);
  if (marked.length !== 1) return;
  const winner = marked[0];
  if (winner.path.general || winner.total < 3 || winner.adopted <= winner.revise) return;
  if (rows.some(row => row.total >= 3 && row.mode !== winner.mode &&
      row.path.nodes.at(-1)?.category === winner.path.nodes.at(-1)?.category)) return winner;
}

export function WorkflowPerformance({ rows, reveal }: { rows: Graph[]; reveal: (index: number) => void }) {
  const entries = rows.flatMap(({ path, modes }, index) => modes.map(mode => ({ ...mode, path, index })));
  const preferred = recommendation(entries);
  const { label, caption, general } = rows[0].path;
  return <section className="mc-runs">
    <table aria-label={label + "的整轮执行对照"}>
      <caption>整轮执行对照 · {caption}</caption>
      <thead><tr>
        <th scope="col">执行方式</th><th scope="col">采纳 / 团队</th>
        <th scope="col">整轮耗时</th><th scope="col">估价上限</th>
      </tr></thead>
      <tbody>
        {entries.map(row => <tr key={row.index + row.mode} className={row === preferred ? "mc-preferred" : undefined}>
          <th scope="row">
            <span>{labels[row.mode]}</span>
            {row === preferred && <strong>历史优选</strong>}
            <button type="button" className="mc-votes" aria-label={`查看${labels[row.mode]}的第 ${row.index + 1} 种分工图`}
              onClick={() => reveal(row.index)}>分工 {row.index + 1} · {row.path.nodes.length} 人</button>
          </th>
          <td>{row.adopted} / {row.total}
            <small>{row.total < 3 ? "未满 3 个" :
              (row.adopted / row.total).toLocaleString("zh-CN", { style: "percent", maximumFractionDigits: 1 })}</small>
          </td>
          <td>{duration(row.median_ms)}<small>{row.median_requests.toLocaleString("zh-CN")} 次请求</small></td>
          <td>{row.median_cost_microusd == null ? "暂无估价" : upperPrice(row.median_cost_microusd / 1e6)}
            <small>{row.median_tokens == null ? "Token 暂缺" : row.median_tokens.toLocaleString("zh-CN") + " Token"}</small>
          </td>
        </tr>)}
      </tbody>
    </table>
    <div className="mc-note mc-method">
      仅统计可核实的完整执行轮次。耗时、请求、Token 和估价取中位数。耗时从派工到执行结束，含工具调用，排除 Admin 规划和 Reviewer 复盘。
      {entries.some(row => row.median_cost_microusd != null) && "估价按当前 KEI 公开价与历史用量折算，实际费用以账单为准。"}
      {!general && "任务规模和交付类型相同，且至少两种执行方式各有 3 个团队的完整记录，才会评出「历史优选」。优先看采纳率。"}
    </div>
  </section>;
}
