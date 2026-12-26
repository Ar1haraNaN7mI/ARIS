import { lazy, Suspense, type ComponentProps } from "react";

const Connections = lazy(() => import("./KeiSettings").then(({ KeiSettings }) => ({ default: KeiSettings })));

export function KeiSettingsPanel(props: ComponentProps<typeof Connections>) {
  return <Suspense fallback={<p className="sc-loading" role="status">正在加载模型与连接…</p>}>
    <Connections {...props} />
  </Suspense>;
}
