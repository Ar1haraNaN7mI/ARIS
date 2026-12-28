import type { SessionEvent } from "./types";

// The runtime loads required skills before a model request. Reuse the completed
// skill presentation while retaining the real event's identity and timestamp.
export function presentSessionEvent(event: SessionEvent): SessionEvent {
  if (event.type !== "skill_loaded") return event;
  return { ...event, type: "tool_result", name: "skill_load", arguments: { name: event.name },
    ok: true, content: `本轮模型上下文已载入完整技能：${event.name}` };
}

const tools = {
  project_results: ["folder", "项目成果"],
  project_memory_save: ["memorySave", "写入项目记忆"], project_memory_search: ["memorySearch", "查找项目记忆"],
  skill_load: ["skillLoad", "加载技能"], skill_search: ["skillSearch", "搜索技能"],
  skill_recommend: ["skillRecommend", "推荐技能"], skill_list: ["catalog", "技能目录"],
  plugin_search: ["pluginSearch", "搜索插件"], plugin_list: ["catalog", "插件目录"],
  mcp_search: ["mcpSearch", "查找 MCP 工具"],
  mcp_request_input: ["mcpInput", "请求补充信息"],
  plugin_install: ["install", "安装插件"], plugin_reload: ["reload", "重载插件"], plugin_unload: ["unload", "卸载插件"],
  read_file: ["fileRead", "读取文件"], write_file: ["fileWrite", "写入文件"], create_file: ["fileWrite", "创建文件"],
  edit_file: ["edit", "编辑文件"], apply_patch: ["edit", "应用补丁"],
  list_dir: ["folder", "列出目录"], glob: ["search", "匹配文件"], grep: ["search", "搜索文本"],
  shell: ["terminal", "运行命令"], web_fetch: ["web", "获取网页"], web_crawl: ["crawl", "抓取网页"],
  video_edit: ["video", "剪辑视频"], poster_render: ["image", "绘制海报"], image_generate: ["image", "生成图片"],
  report_calculate: ["calculate", "核算数据"], computer_open: ["browser", "打开浏览器"],
  computer_close: ["closePage", "关闭浏览器"], computer_tabs: ["tabs", "查看标签页"], computer_observe: ["screenshot", "观察页面"],
} as const;

const browserActions = {
  navigate: ["web", "访问网址"], click: ["pointer", "点击"], double_click: ["doubleClick", "双击"],
  move: ["move", "移动指针"], type: ["keyboard", "输入文字"], keypress: ["key", "按键"], scroll: ["scroll", "滚动"],
  drag: ["drag", "拖动"], wait: ["wait", "等待页面"], new_page: ["newPage", "新建标签页"],
  select_page: ["tabs", "切换标签页"], screenshot: ["screenshot", "截取页面"],
} as const;
const resultActions = { search: ["resultSearch", "查找项目成果"], read: ["resultRead", "读取项目成果"] } as const;
const draftActions = {
  review: ["memoryReview", "审阅记忆方案"],
  create: ["memoryDraft", "起草记忆方案"], edit: ["memoryRevise", "修改记忆方案"],
  read: ["memoryCompare", "查阅记忆方案"],
} as const;
export type ToolKind = typeof tools[keyof typeof tools][0] | typeof browserActions[keyof typeof browserActions][0]
  | typeof draftActions[keyof typeof draftActions][0]
  | typeof resultActions[keyof typeof resultActions][0] | "pluginRun" | "mcpRun" | "tool";
export type ToolView = { kind: ToolKind; glyph?: ToolKind; name: string; label: string; title: string };
export type ToolState = "running" | "success" | "failed" | "returned" | "unconfirmed";
export const toolStateLabels: Record<ToolState, string> = {
  running: "执行中", success: "已完成", failed: "失败", returned: "已返回", unconfirmed: "未收到结果",
};
export function toolState(ok: boolean | undefined, returned: boolean, running: boolean): ToolState {
  if (ok === true) return "success";
  if (ok === false) return "failed";
  return returned ? "returned" : running ? "running" : "unconfirmed";
}

export function presentTool(raw?: string, args?: unknown): ToolView {
  const name = raw || "";
  const fields = args && typeof args === "object" ? args as Record<string, unknown> : {};
  const browserAction = name === "computer_act" && typeof fields.action === "string" && Object.hasOwn(browserActions, fields.action)
    ? browserActions[fields.action as keyof typeof browserActions] : undefined;
  const resultAction = name === "project_results" && (fields.action === "search" || fields.action === "read")
    ? resultActions[fields.action] : undefined;
  const draftAction = name === "project_memory_propose" ? (fields.proposal_id ? draftActions.edit : draftActions.create)
    : name === "project_memory_search" && fields.proposal_id ? draftActions.read
    : name === "agent_tunnel" && fields.action === "review_draft" ? draftActions.review : undefined;
  const builtIn = draftAction ?? browserAction ?? resultAction ?? (Object.hasOwn(tools, name) ? tools[name as keyof typeof tools] : undefined);
  // Native plugin names use dots. Some OpenAI-compatible clients encode
  // namespace separators as underscores. Catalog commands take precedence.
  const plugin = !builtIn && /^plugin(?:\.|__?)(.+?)(?:\.|__?)(.+)$/.test(name);
  const mcp = /^mcp\.([^.]+)\.(.+)$/.exec(name);
  const [kind, action] = builtIn ?? (plugin ? ["pluginRun", "运行插件"] :
    mcp ? ["mcpRun", "MCP"] :
    name.startsWith("browser_") ? ["browser", "操作浏览器"] : ["tool", name || "工具调用"]);
  const target = kind === "skillLoad" && typeof fields.name === "string" ? fields.name :
    draftAction && typeof fields.name === "string" ? fields.name :
    kind === "memorySave" && typeof fields.title === "string" ? fields.title :
    mcp ? `${mcp[1]}.${mcp[2]}` : kind === "mcpSearch" && typeof fields.query === "string" ? fields.query :
    plugin ? name.replace(/^plugin(?:\.|__?)/, "") : kind === "browser" ? name : "";
  const label = target ? `${action} · ${target}` : action;
  const operation = name.split(/[._]+/).pop();
  const glyph = plugin && operation === "calculate" ? "calculate" : plugin && operation === "search" ? "search" :
    plugin && operation === "fetch" ? "web" : undefined;
  return { kind, glyph, name, label, title: name && label !== name ? `${label} (${name})` : label };
}
