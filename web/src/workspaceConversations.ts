type Location = { team: string; agent: string };

function key(project: string, item: string, ...ids: string[]) {
  return JSON.stringify(["aris.conversations", project, item, ...ids]);
}

function stored(id: string): string {
  try { return localStorage.getItem(id) ?? ""; } catch { return ""; }
}

function store(id: string, value: string) {
  try {
    if (value) localStorage.setItem(id, value);
    else localStorage.removeItem(id);
  } catch { /* Browsers with storage disabled can still hold a conversation. */ }
}

export function lastConversation(project: string): Location | undefined {
  try {
    const entry = JSON.parse(stored(key(project, "last")));
    if (entry && typeof entry.team === "string" && typeof entry.agent === "string") return entry;
  } catch { /* First launch or a stale preference. */ }
}

export function rememberConversation(project?: string, team?: string, agent = "overview") {
  if (project) store(key(project, "last"), team ? JSON.stringify({ team, agent }) : "");
}

export function lastChat(project?: string) {
  return (project && stored(key(project, "independent"))) || undefined;
}

export function rememberChat(project: string, id?: string) {
  store(key(project, "independent"), id || "");
}

export function composerDraftKey(project?: string, team = "", agent = "") {
  return project ? key(project, "draft", team, agent) : undefined;
}

export const readDraft = (id?: string) => id ? stored(id) : "";
export const saveDraft = (id: string | undefined, value: string) => { if (id) store(id, value); };
