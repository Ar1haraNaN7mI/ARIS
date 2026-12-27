import { ChevronRightIcon } from "@radix-ui/react-icons";
import { Breakdown, price, priceRange, type Summary } from "./ConversationBreakdown";
import { FollowupActivity, headline, type Activity } from "./FollowupActivity";
import { FollowupLinks, type FollowupNavigation } from "./FollowupLinks";

type Basis = {
  roles: number; usage_roles: number; priced_roles: number; calls: number; attempts: number;
  low_usd: number | null; high_usd: number | null;
};
const previousStatus = {
  current: "上次交付可沿用", unverified: "上次交付待核对", unpublished: "上次未交付",
  affected: "上次交付待更新", new: "本轮新增角色",
};
type Role = {
  agent_id: string; session_id: string; name: string; selected: boolean;
  previous_status: keyof typeof previousStatus; model: string | null; fallback_models: string[];
  previous_turn: string | null; previous: Basis; actual: Summary; activity?: Activity;
};
export type Followup = {
  id: string; at: string; selected: Basis; skipped: Basis; all: Basis;
  admin: Summary; workers: Summary; roles: Role[]; admin_activity?: Activity;
};
type Options = { selected?: string; billing: boolean; cached: boolean; navigation?: FollowupNavigation };
export type FollowupView = { open: boolean; id?: string };

// The three baselines are independent, server-verified projections. A new
// role has no comparable turn; never fill a gap by subtracting two totals.
function estimate(row: Basis, cached: boolean) {
  if (!row.roles) return "无角色";
  if (!row.usage_roles || !row.attempts) return "缺少上次交付用量";
  const usage = `${row.calls} 次调用 · ${row.attempts} 次请求`;
  if (row.usage_roles !== row.roles) return `已知 ${row.usage_roles}/${row.roles} 个角色 · ${usage} · 未完整计价`;
  const cost = !cached ? "待刷新公开价" : row.priced_roles !== row.roles
    ? `已计价 ${row.priced_roles}/${row.roles} 个角色` : priceRange(row.low_usd, row.high_usd);
  return `${usage} · ${cost}`;
}

function actual(s: Summary, cached: boolean) {
  const turns = s.turns ? `${s.turns} 轮 · ` : "";
  if (!s.attempts) return turns + (s.incomplete ? "回执不完整" : "暂无请求回执");
  if (s.incomplete) return `已记录 ${turns}${s.attempts} 次请求 · 回执不完整`;
  const reference = price(s, cached);
  return `${turns}${s.attempts} 次请求 · ${reference === "未完整计价" ? reference : "参考 " + reference}`;
}

function assignment(role: Role) {
  if (role.selected) return "已派工";
  return role.actual.turns || role.actual.attempts ? "计划外开工" : "未派工";
}

function roleLabel(roles: Role[], role: Role) {
  return roles.some(other => other.agent_id !== role.agent_id && other.name === role.name)
    ? `${role.name}（${role.agent_id}）` : role.name || role.agent_id;
}

function RoleChange({ role }: { role: Role }) {
  const change = headline(role.activity, role.actual);
  return change ? <span className="cu-change">{change}</span> : null;
}

function Comparison({ item, cached, billing, selected, navigation }: Options & { item: Followup }) {
  const grouped: [string, Basis][] = [["按需派工", item.selected], ["未派工", item.skipped], ["全员重跑", item.all]];
  const executed: [string, Summary][] = [["执行角色合计", item.workers], ["Admin", item.admin]];
  return <>
    <section aria-label="上次交付重估" className="cu-estimates">
      <strong>按上次交付重估</strong>
      {grouped.map(([label, basis]) => <div className="cu-line" key={label}>
        <span>{label} · {basis.roles} 个角色</span><span>{estimate(basis, cached)}</span>
      </div>)}
      <p>按各角色上次交付的请求量、本次派工时的主备模型和 KEI 公开价重估。未派工一行展示跳过的历史工作量，实际节省金额未知。</p>
    </section>
    <section aria-label="本次实际请求">
      <strong>本次实际请求</strong>
      <p>执行角色含再次开工和临时协作，Admin 单列。展开可查看回执明细。</p>
      {executed.map(([label, value]) => <details key={label}>
        <summary><ChevronRightIcon aria-hidden="true" /><strong>{label}</strong><span>{actual(value, cached)}</span></summary>
        <Breakdown value={value} cached={cached} billing={billing} />
        {label === "Admin" && <>
          <FollowupActivity activity={item.admin_activity} now={value} billing={billing} cached={cached} />
          <FollowupLinks navigation={navigation} item={item} billing={billing} cached={cached} />
        </>}
      </details>)}
    </section>
    <section aria-label="续办角色明细">
      <strong>各角色明细</strong>
      {item.roles.map(role => <details key={JSON.stringify([role.agent_id, role.session_id])}
        data-selected={!!selected && role.session_id === selected}>
        <summary><ChevronRightIcon aria-hidden="true" />
          <strong>{roleLabel(item.roles, role)} · {assignment(role)}</strong>
          <span>{actual(role.actual, cached)}</span>
          <RoleChange role={role} />
        </summary>
        <div className="cu-reestimate">
          <span title={role.previous_turn ? `原交付轮次 ${role.previous_turn}` : undefined}>{previousStatus[role.previous_status]}</span>
          {" · "}主模型 {role.model || "未记录"}{!!role.fallback_models?.length && " · 备用 " + role.fallback_models.join(" → ")}
          <div>历史重估 · {role.previous_status === "new" || !role.previous_turn ? "无可比交付" : estimate(role.previous, cached)}</div>
        </div>
        <Breakdown value={role.actual} cached={cached} billing={billing} />
        <FollowupActivity activity={role.activity} now={role.actual} billing={billing} cached={cached} />
        <FollowupLinks navigation={navigation} item={item} role={role} billing={billing} cached={cached} />
      </details>)}
    </section>
  </>;
}

export function FollowupUsage({ items, view, onChange, ...options }: Options & {
  items: Followup[]; view: FollowupView; onChange: (value: FollowupView) => void;
}) {
  const item = items.find(row => row.id === view.id) ?? items[0];
  if (!item) return null;
  const date = (at: string) => Number.isFinite(Date.parse(at)) ? new Date(at).toLocaleString("zh-CN") : "时间未记录";
  return <details className="cu-followup" open={view.open}>
    <summary onClick={event => { event.preventDefault(); onChange({ ...view, open: !view.open }); }}>
      <ChevronRightIcon aria-hidden="true" /><strong>续办对比</strong>
      <span>{item !== items[0] && `第 ${items.length - items.indexOf(item)} 次 · `}按需派工 {item.selected.roles}/{item.all.roles} 个角色</span>
    </summary>
    {view.open && <div className="cu-followup-body">
      {items.length > 1 ? <label>续办轮次
        <select value={item.id} onChange={event => onChange({ open: true, id: event.target.value })}>
          {items.map((row, index) => <option key={row.id} value={row.id}>
            第 {items.length - index} 次 · {date(row.at)}{!index && "（最近）"}
          </option>)}
        </select>
      </label> : <time dateTime={item.at}>{date(item.at)}</time>}
      <Comparison key={item.id} item={item} {...options} />
    </div>}
  </details>;
}
