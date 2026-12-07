import { useState } from "react";
import { Cross1Icon, PlusIcon } from "@radix-ui/react-icons";
import type { Bootstrap } from "../types";

export function MountedCatalog({ data, onClose, onManage }: { data: Bootstrap; onClose: () => void; onManage: () => void }) {
  const [tab, setTab] = useState<"skills" | "plugins">("skills");
  const [search, setSearch] = useState("");
  const skills = data.skills.filter((item) =>
    `${item.name} ${item.description}`
      .toLowerCase()
      .includes(search.toLowerCase()),
  );
  const plugins = data.plugins.filter((item) =>
    item.name.toLowerCase().includes(search.toLowerCase()),
  );
  return (
    <aside className="catalog" aria-label="本机能力目录">
      <div className="catalog-heading">
        <div>
          <span className="eyebrow">LOCAL REGISTRY</span>
          <h2>已挂载能力</h2>
        </div>
        <button
          className="icon-button"
          onClick={onClose}
          aria-label="关闭能力目录"
        >
          <Cross1Icon />
        </button>
      </div>
      <div className="catalog-tabs" role="tablist" aria-label="能力类型">
        <button
          role="tab"
          aria-selected={tab === "skills"}
          onClick={() => setTab("skills")}
        >
          Skills <b>{data.skills.length}</b>
        </button>
        <button
          role="tab"
          aria-selected={tab === "plugins"}
          onClick={() => setTab("plugins")}
        >
          Plugins <b>{data.plugins.length}</b>
        </button>
      </div>
      <input
        className="catalog-search"
        aria-label="搜索已挂载能力"
        placeholder="搜索名称或说明…"
        value={search}
        onChange={(event) => setSearch(event.target.value)}
      />
      <div
        className="catalog-list"
        role="tabpanel"
        aria-label={tab === "skills" ? "Skills" : "Plugins"}
      >
        {tab === "skills"
          ? skills.map((item) => (
              <details className="registry-item" key={item.source + item.name}>
                <summary>
                  <span className="registry-symbol">S</span>
                  <span className="registry-name" title={item.name}>
                    {item.name}
                    <small>SKILL / LOADED</small>
                  </span>
                  <PlusIcon />
                </summary>
                <div className="registry-detail">
                  <p>{item.description || "此能力未提供描述。"}</p>
                  <code>{item.source}</code>
                </div>
              </details>
            ))
          : plugins.map((item) => (
              <details className="registry-item" key={item.id}>
                <summary>
                  <span className="registry-symbol">P</span>
                  <span className="registry-name">
                    {item.name}
                    <small>{item.tool_count} TOOLS / LOADED</small>
                  </span>
                  <PlusIcon />
                </summary>
                <div className="registry-detail">
                  <code>{item.id}</code>
                  <p>{item.tool_count} 个工具已挂载到当前运行时。</p>
                </div>
              </details>
            ))}
        {(tab === "skills" ? skills : plugins).length === 0 && (
          <p className="subtle empty-list">
            {search ? "没有匹配的能力。" : "当前没有已挂载项目。"}
          </p>
        )}
      </div>
      <div className="catalog-note">
        <span className="status-dot" />
        <button className="sc-button" onClick={onManage}>安装和管理扩展</button>
      </div>
    </aside>
  );
}
