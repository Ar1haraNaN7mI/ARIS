import { lazy, Suspense, useState } from "react";
import { TeamWorkspace } from "./TeamWorkspace";
import type { Bootstrap, Profile } from "./types";

const ChatWorkspace = lazy(() => import("./ChatWorkspace").then(({ ChatWorkspace }) => ({ default: ChatWorkspace })));

export function App({ initialData, latestProfile }: { initialData?: Bootstrap; latestProfile?: Profile }) {
  const [chat, setChat] = useState(false);
  return chat ? <Suspense fallback={<p role="status">正在打开对话…</p>}><ChatWorkspace initialData={initialData} latestProfile={latestProfile} onTeams={() => setChat(false)} /></Suspense>
    : <TeamWorkspace initialData={initialData} latestProfile={latestProfile} onChat={() => setChat(true)} />;
}
