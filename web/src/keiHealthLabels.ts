import type { KeiHealth } from "./types";

const causes = { rate_limit: "请求限流", timeout: "请求超时", connection: "连接失败", server_error: "服务异常" };

export function routeReason(health: KeiHealth) {
  return (health.http_status ? "HTTP " + health.http_status + " · " : "") + causes[health.reason];
}

// Receipts use their frozen countdown. Only settings pass elapsed wall time.
export function routeState(health: KeiHealth, elapsed = 0) {
  if (health.state === "probing") return "正在验证恢复情况";
  const seconds = Math.max(0, Math.ceil(health.retry_after_secs - elapsed / 1000));
  if (health.state === "cooldown" && seconds > 0) return "冷却剩余 " + seconds + " 秒";
  return "等待下一次任务重试";
}
