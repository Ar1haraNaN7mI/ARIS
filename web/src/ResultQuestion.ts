import { createContext } from "react";
import type { ThreadTarget } from "./resultThreadModel";

// Scoped to the actual worker's native receipt. Other comparison surfaces
// (archive, project memory, readers list) cannot pick a sender by name.
export const ResultQuestion = createContext<{
  target: ThreadTarget;
  prepare?: (text: string) => void;
} | undefined>(undefined);
