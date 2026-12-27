import { createContext } from "react";

type Revision = { team_id: string; revision: string };
export type Start = {
  memory_id: string; latest_updated_at: string; revisions: Revision[];
  concurrency: number; budget_usd: number | null; resume_id?: string;
};
export type ResumeItem = {
  team_id: string; name: string; revision: string | null;
  mode: "retry" | "pending" | "completed" | "waiting_input" | "blocked";
  remaining: string[]; retained: string[]; message: string; high_usd: number | null;
  models?: { name: string; model: string | null; previous_model: string | null }[];
};
export type ResumePlan = Omit<Start, "revisions" | "resume_id"> & {
  id: string; workspace: string; items: ResumeItem[];
};
type Commands = { locked: boolean; active: boolean; start: (plan: Start) => Promise<boolean> };
export const QueueContext = createContext<Commands | null>(null);

export function canResume(item: ResumeItem) {
  return (item.mode === "retry" || item.mode === "pending") && !!item.revision && item.remaining.length > 0;
}

export function remainingRoles({ remaining, models }: ResumeItem) {
  const assignments = [...(models ?? [])];
  return remaining.map(name => {
    const index = assignments.findIndex(role => role.name === name);
    if (index === -1) return name;
    const [{ model, previous_model: previous }] = assignments.splice(index, 1);
    const change = model && previous && previous !== model ? previous + " → " : "";
    return name + "（" + change + (model || "本次模型待确认") + "）";
  }).join("、");
}

export { format, upperPrice } from "../publicPrice";
