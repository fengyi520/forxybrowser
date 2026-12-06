import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { RtEngineStatus, RtProgress } from "../../../shared/types";
import { toast } from "../../../shared/model/toast";

type EngineInstallState = {
  /// The engine being installed or updated right now; null when idle.
  activeId: string | null;
  /// The latest `runtime:progress` payload of the running install.
  prog: RtProgress | null;
  /// How many installs have finished, either way, since the app started.
  /// The engine list refetches whenever it moves.
  settled: number;
  /// Download/update one engine and follow it to the end, wherever the user
  /// navigates in the meantime.
  install: (engine: RtEngineStatus, force: boolean) => Promise<void>;
};

let eventsReady: Promise<void> | undefined;

/// Subscribe to the install progress once per process, and never tear it
/// down. The Engines page unmounts on every page switch while the download
/// keeps going in the backend, so a listener tied to the page lost whatever
/// fired in between.
function ensureEvents(): Promise<void> {
  if (!eventsReady) {
    eventsReady = listen<RtProgress>("runtime:progress", (e) => {
      // Only an install this store started can be reporting: ignore whatever
      // trails in after it settled, so no stale payload outlives the install.
      if (useEngineInstall.getState().activeId === null) return;
      useEngineInstall.setState({ prog: e.payload });
    })
      .then(() => {})
      .catch(() => {
        // Plain-browser dev preview: no event plugin. The install itself
        // still reports through its own promise.
      });
  }
  return eventsReady;
}

/// The engine install in progress. Module-level on purpose: the state used to
/// live in `EngineManagerCard`, which unmounts the moment the user switches
/// pages — taking the progress bar with it while the download carried on, so
/// coming back showed an idle button on an engine that was still downloading.
export const useEngineInstall = create<EngineInstallState>((set, get) => ({
  activeId: null,
  prog: null,
  settled: 0,

  install: async (engine, force) => {
    // One install at a time. The other buttons are disabled while one runs;
    // this keeps a double click from starting the same download twice.
    if (get().activeId !== null) return;
    set({ activeId: engine.id, prog: null });
    // Registered before the install starts, so no progress event is missed.
    await ensureEvents();
    try {
      await invoke("runtime_install", { engineId: engine.id, force });
      toast.ok(force ? `${engine.label} 已更新` : `${engine.label} 已安装`);
    } catch (e: any) {
      const msg = typeof e === "string" ? e : (e?.message ?? String(e));
      toast.err(msg);
    }
    // `runtime:done` only fires on success; the promise settling covers a
    // failed install too, so the engines unlock either way.
    set((s) => ({ activeId: null, prog: null, settled: s.settled + 1 }));
  },
}));
