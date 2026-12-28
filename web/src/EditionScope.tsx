import { createContext, lazy, Suspense, useContext, useState, type ReactNode } from "react";
import type { EditionQuery } from "./editionModel";

const Dialog = lazy(() => import("./EditionDialog").then(m => ({ default: m.EditionDialog })));
const Open = createContext<((query: EditionQuery) => void) | undefined>(undefined);
export const useEditions = () => useContext(Open);

// Lives inside the unlocked workspace. No global event, persisted transcript
// or model tool exposes one reader's discussion to a different reader.
export function EditionScope({ token, workspace, children }: { token?: string; workspace?: string; children: ReactNode }) {
  const [active, select] = useState<{ query: EditionQuery; trigger: Element | null }>();
  return <Open.Provider value={token && workspace ? query => {
    if (query.workspace === workspace) select({ query, trigger: document.activeElement });
  } : undefined}>
    {children}
    {active && token && active.query.workspace === workspace &&
      <Suspense fallback={<div role="status" className="pr-switch-error">正在打开稿件协商…</div>}>
        <Dialog token={token} initial={active.query} trigger={active.trigger} close={() => select(undefined)} />
      </Suspense>}
  </Open.Provider>;
}
