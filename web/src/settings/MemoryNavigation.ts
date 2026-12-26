import { createContext } from "react";
import type { ProjectNavigation } from "../ProjectSidebar";

// Settings render through a portal. Keep the originating workspace's
// navigation in React, without putting tokens or IDs on window events.
export const MemoryNavigation = createContext<Pick<ProjectNavigation, "open" | "busy"> | undefined>(undefined);
