import type { Team, TeamTunnel, TunnelMessage } from "./teamTypes";

export type PeerMeta = {
  source_id: string; owner_id: string; kind: "web" | "delivery"; observed_at: string;
  tool?: "web_crawl" | "web_fetch"; url?: string; files?: string[];
};
type TeamEvent = Team["events"][number];
export type PeerActivity = {
  event: TeamEvent; action: "read_source" | "review_source"; reader: string; source: PeerMeta; turn: string;
  review?: { tunnel: TeamTunnel; message: TunnelMessage };
};

export const objectValue = (value: unknown): Record<string, unknown> | undefined =>
  value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
export const hasText = (value: unknown): value is string => typeof value === "string" && !!value.trim();
export function parseObject(value: unknown) {
  try { return objectValue(typeof value === "string" ? JSON.parse(value) : value); } catch { return; }
}

export function sourceMeta(value: unknown): PeerMeta | undefined {
  const row = objectValue(value);
  if (!row || !hasText(row.source_id) || !hasText(row.owner_id) || !hasText(row.observed_at) ||
    !Number.isFinite(Date.parse(row.observed_at)) || (row.kind !== "web" && row.kind !== "delivery") ||
    (row.tool != null && row.tool !== "web_crawl" && row.tool !== "web_fetch") ||
    (row.url != null && !hasText(row.url)) ||
    (row.files != null && (!Array.isArray(row.files) || !row.files.every(hasText)))) return;
  return { source_id: row.source_id, owner_id: row.owner_id, observed_at: row.observed_at, kind: row.kind,
    url: row.url ?? undefined, files: row.files ?? undefined, tool: row.tool ?? undefined };
}

export function sourceTitle(source: PeerMeta) {
  const title = source.kind === "web" ? (source.tool === "web_crawl" ? "网页抓取" : "网页来源") : "交付成果";
  return [title, source.url, source.files?.join("、")].filter(Boolean).join(" · ");
}

export function sourceText(source: PeerMeta) {
  return `${sourceTitle(source)}\n来源编号 ${source.source_id} · 记录于 ${new Date(source.observed_at).toLocaleString("zh-CN")}`;
}

export function sameSource(a: PeerMeta, b: PeerMeta) {
  return a.source_id === b.source_id && a.owner_id === b.owner_id && a.kind === b.kind &&
    a.observed_at === b.observed_at && a.url === b.url && a.tool === b.tool &&
    JSON.stringify(a.files || []) === JSON.stringify(b.files || []);
}

export const taggedReview = (message: TunnelMessage) => objectValue(message.data)?.type === "aris.cross_review";

// Only a direct answer from the original owner can inherit the question's source.
export function reviewSource(tunnel: TeamTunnel, message: TunnelMessage) {
  const answer = message.kind === "answer" || (message.kind === "message" && !message.expects_reply && !!message.reply_to);
  const question = answer ? tunnel.messages.find(row => row.id === message.reply_to &&
    row.from === message.to && row.to === message.from && row.seq < message.seq) : message;
  if (question?.kind !== "question" || !taggedReview(question) || question.from === question.to ||
    !tunnel.participants.includes(question.from) || !tunnel.participants.includes(question.to)) return;
  const source = sourceMeta(question.data);
  if (source?.owner_id === question.to) return { source, question, answer };
}

export function isSourceEvent(event: TeamEvent) {
  return event.kind === "peer_source_read" || event.kind === "peer_source_review";
}

export function peerActivity(team: Team, event: TeamEvent): PeerActivity | undefined {
  if (!isSourceEvent(event)) return;
  const data = parseObject(event.message);
  const source = sourceMeta(data);
  const reader = event.agent_id;
  if (!data || !source || !hasText(data.turn_id) || !reader || reader === source.owner_id ||
    !team.agents.some(agent => agent.id === reader) || !team.agents.some(agent => agent.id === source.owner_id)) return;
  const activity: PeerActivity = { event, reader, source, turn: data.turn_id,
    action: event.kind === "peer_source_read" ? "read_source" : "review_source" };
  if (activity.action === "review_source") {
    const tunnel = team.tunnels?.find(item => item.id === data.tunnel_id);
    const message = tunnel?.messages.find(item => item.id === data.message_id && item.kind === "question" && item.from === reader &&
      (!item.turn_id || item.turn_id === data.turn_id));
    if (tunnel && message) {
      const review = reviewSource(tunnel, message);
      if (review && sameSource(source, review.source)) activity.review = { tunnel, message };
    }
  }
  return activity;
}

export function peerTitle(activity: PeerActivity, team: Team) {
  const name = (id: string) => team.agents.find(agent => agent.id === id)?.name || id;
  const reader = name(activity.reader), owner = name(activity.source.owner_id);
  return activity.action === "read_source" ? `${reader} 查阅了 ${owner} 的${activity.source.kind === "web" ? "网页来源" : "交付成果"}`
    : `${reader} 向 ${owner} 发起交叉审阅`;
}

export const missingSource = "来源记录不完整，无法核对查阅双方。";
export const missingReview = "未找到与来源对应的审阅问答。";
