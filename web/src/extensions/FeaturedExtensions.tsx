import { ExternalLinkIcon, PlusIcon } from "@radix-ui/react-icons";
import type { ExtensionKind, ExtensionSnapshot, InstallRequest } from "./catalog";

const featured = {
  plugin: [{
    id: "campaign-metrics", name: "投放指标", publisher: "ARIS",
    description: "用投放费用、线索数、成交人数和收入核算 CPL、CPA 与 ROAS。",
    source: "https://github.com/Ar1haraNaN7mI/ARIS/tree/main/examples/extensions/campaign-metrics",
  }, {
    id: "microsoft-docs", name: "Microsoft Learn 文档", publisher: "Microsoft",
    description: "通过官方 MCP 工具查找 Microsoft 技术文档、API 说明和代码示例。",
    source: "https://github.com/MicrosoftDocs/mcp",
  }],
  skill: [{
    id: "brand-guidelines", name: "Anthropic 品牌规范", publisher: "Anthropic",
    description: "为演示文稿和设计稿应用 Anthropic 的品牌色、标题和正文字体。",
    source: "https://github.com/anthropics/skills/tree/main/skills/brand-guidelines",
  }],
};

export function FeaturedExtensions({ kind, snapshot, busy, onInstall }: {
  kind: ExtensionKind; snapshot: ExtensionSnapshot; busy: boolean; onInstall: (params: InstallRequest) => Promise<boolean>;
}) {
  return <section className="ext-featured" aria-label="精选扩展">
    <h3>精选扩展</h3>
    {featured[kind].map(entry => {
      const plugin = kind === "plugin" ? snapshot.plugins.find(item => item.id === entry.id) : undefined;
      const installed = plugin ?? snapshot.skills.find(item => kind === "skill" && item.name === entry.id);
      const loadFailed = plugin?.error || (plugin?.enabled && !plugin.mounted);
      const status = loadFailed ? "加载失败" : installed?.enabled ? "已安装" : "已停用";
      return <article key={entry.id}>
        <div className="ext-featured-copy">
          <strong>{entry.name}</strong><p>{entry.description}</p>
          <a href={entry.source} target="_blank" rel="noreferrer">{entry.publisher} · GitHub <ExternalLinkIcon aria-hidden="true" /></a>
        </div>
        {installed ? <span className="ext-state">{status}</span> :
          <button className="sc-button" disabled={busy} aria-label={`一键安装${entry.name}`}
            onClick={() => void onInstall({ kind, source: entry.source })}><PlusIcon />安装</button>}
      </article>;
    })}
  </section>;
}
