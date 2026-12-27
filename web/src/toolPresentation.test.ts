import { expect, it } from "vitest";
import { presentTool, toolState } from "./toolPresentation";

it("distinguishes proposals, peer reads and official saves in each lane", () => {
  const args = {name: "移动端", title: "主色", content: "未发布方案"};
  const edit = {...args, proposal_id: "v"};
  expect(presentTool("project_memory_propose", args)).toMatchObject({ kind: "memoryDraft", label: "起草记忆方案 · 移动端" });
  expect(presentTool("project_memory_propose", edit).kind).toBe("memoryRevise");
  expect(presentTool("project_memory_search", { proposal_id: "v" }).kind).toBe("memoryCompare");
  expect(presentTool("project_memory_search").kind).toBe("memorySearch");
  expect(presentTool("project_memory_save", args).kind).toBe("memorySave");
});

it("recognizes skill, plugin and native tools while retaining the original wire name", () => {
  const longName = "plugin.source_reader." + "operation_".repeat(25);
  for (const [name, kind] of [[longName, "pluginRun"], ["plugin__reader__get_page", "pluginRun"], ["plugin_reader_get_page", "pluginRun"],
    ["mcp.catalog.get_item", "mcpRun"], ["mcp_search", "mcpSearch"], ["plugin_search", "pluginSearch"], ["skill_search", "skillSearch"], ["skill_load", "skillLoad"], ["shell", "terminal"],
    ["write_file", "fileWrite"], ["read_file", "fileRead"], ["web_crawl", "crawl"], ["custom_tool", "tool"]]) {
    const view = presentTool(name);
    expect(view.kind).toBe(kind);
    expect(view.title).toContain(name);
  }
  expect(presentTool("skill_load", { name: "文案审校" }).label).toBe("加载技能 · 文案审校");
  expect(presentTool("mcp.catalog.get_item").label).toBe("MCP · catalog.get_item");
  expect(toolState(undefined, true, false)).toBe("returned");
  expect(toolState(undefined, false, false)).toBe("unconfirmed");
});
