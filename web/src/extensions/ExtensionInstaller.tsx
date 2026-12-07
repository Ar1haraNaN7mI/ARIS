import { useState } from "react";
import { DownloadIcon } from "@radix-ui/react-icons";
import type { ExtensionKind, InstallRequest } from "./catalog";

interface Props {
  kind: ExtensionKind;
  installRoot: string;
  busy: boolean;
  installing: boolean;
  onInstall: (params: InstallRequest) => Promise<boolean>;
}

export function ExtensionInstaller({ kind, installRoot, busy, installing, onInstall }: Props) {
  const [source, setSource] = useState("");
  const [ref, setRef] = useState("");
  const github = /^https:\/\/github\.com\//i.test(source.trim());
  const label = kind === "skill" ? "技能" : "插件";
  return <form className="ext-install" onSubmit={async event => {
    event.preventDefault();
    if (busy || !source.trim()) return;
    const params = { kind, source: source.trim(), ...(github && ref.trim() ? { ref: ref.trim() } : {}) };
    if (await onInstall(params)) { setSource(""); setRef(""); }
  }}>
    <div className="ext-install-title"><DownloadIcon aria-hidden="true" /><strong>安装{label}</strong></div>
    <div className="ext-install-controls">
      <label className="sc-field"><span>GitHub 链接或本机路径</span>
        <input className="sc-input" required autoComplete="off" value={source} disabled={busy}
          onChange={event => setSource(event.target.value)} placeholder="粘贴仓库链接、子目录链接或本机完整目录路径" />
      </label>
      <button className="sc-button sc-primary" type="submit" disabled={busy || !source.trim()}>{installing ? "正在安装…" : `安装${label}`}</button>
    </div>
    <p className="ext-meta">{kind === "skill" ? "支持 SKILL.md 技能目录和 HTTPS 压缩包。" : "支持 ARIS 插件，以及含技能或公开 HTTPS MCP 工具的 Claude、Codex 和 Gemini 扩展。"}</p>
    {kind === "plugin" && <details className="ext-revision"><summary>本机安装位置</summary><code className="ext-path">{installRoot}</code></details>}
    {github && <details className="ext-revision"><summary>指定 Git 版本</summary>
      <label className="sc-field"><span>分支、标签或提交</span><input className="sc-input" value={ref}
        disabled={busy} onChange={event => setRef(event.target.value)} placeholder="默认使用链接所指的版本" /></label>
    </details>}
  </form>;
}
