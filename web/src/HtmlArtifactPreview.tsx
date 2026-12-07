import { useMemo, useState } from "react";

const staticTags = new Set(("a abbr address article aside b bdi bdo blockquote br caption cite code col colgroup dd del details dfn div dl dt em figcaption figure footer h1 h2 h3 h4 h5 h6 header hr i img ins kbd li main mark nav ol p pre q rp rt ruby s samp section small span strong style sub summary sup table tbody td tfoot th thead time tr u ul var wbr").split(" "));
const staticAttributes = new Set(("class id style title lang dir role alt width height colspan rowspan scope start value open datetime").split(" "));
const previewPolicy = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-src 'none'";

function previewDocument(source: string) {
  // Template contents are inert. Only static HTML and embedded raster images reach the frame.
  const template = document.createElement("template");
  template.innerHTML = source;
  template.content.querySelectorAll("*").forEach((element) => {
    if (element.namespaceURI !== "http://www.w3.org/1999/xhtml" || !staticTags.has(element.localName)) {
      element.remove();
      return;
    }
    for (const { name, value } of Array.from(element.attributes)) {
      const raster = element.localName === "img" && name === "src" && /^data:image\/(?:png|jpeg|gif|webp|avif);base64,/i.test(value);
      if (!raster && !staticAttributes.has(name) && !name.startsWith("aria-")) element.removeAttribute(name);
    }
  });
  return `<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${previewPolicy}"><meta name="viewport" content="width=device-width,initial-scale=1"></head><body>${template.innerHTML}</body></html>`;
}

export function HtmlArtifactPreview({ name, content }: { name: string; content: string }) {
  const [source, setSource] = useState(false);
  const srcDoc = useMemo(() => previewDocument(content), [content]);
  const download = () => {
    const url = URL.createObjectURL(new Blob([content], { type: "text/html;charset=utf-8" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = name.split(/[\\/]/).at(-1) || "交付.html";
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  };
  return <>
    <nav aria-label="HTML 文件操作">
      <button type="button" aria-pressed={!source} onClick={() => setSource(false)}>预览</button>
      <button type="button" aria-pressed={source} onClick={() => setSource(true)}>源代码</button>
      <button type="button" onClick={download}>下载原文件</button>
    </nav>
    {source ? <pre className="lp-html-source"><code>{content}</code></pre> :
      <iframe className="lp-html-preview" title={`预览 ${name}`} sandbox="" referrerPolicy="no-referrer" srcDoc={srcDoc} />}
  </>;
}
