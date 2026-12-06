import { useEffect, useRef } from "react";
import { helperProfiles, helperShow, helperClose } from "../../entities/profile/model/api";

/**
 * Opens and closes the Shard Helper panel as pages come and go. Renders nothing;
 * lives in the main window because the panel cannot watch for its own reason to
 * exist. Polls — the event is second-scale and the call reads a map in memory.
 */
export function HelperWatcher() {
  const shownFor = useRef<string | null>(null);
  // The launcher is where profiles, settings and reports are worked on. A form
  // prompt belongs to a browser page, so it must not float over the launcher
  // while the launcher has focus.
  const suppressed = useRef(false);

  useEffect(() => {
    let alive = true;
    const onFocus = () => {
      suppressed.current = true;
      shownFor.current = null;
      void helperClose();
    };
    const onBlur = () => { suppressed.current = false; };
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    const tick = async () => {
      if (!alive || suppressed.current) return;
      try {
        const profiles = await helperProfiles();
        if (!alive || suppressed.current) return;
        // One panel, so one profile: two would fight for the same corner.
        const next = profiles[0] ?? null;
        if (next === shownFor.current) return;
        shownFor.current = next;
        if (next) await helperShow(next);
        else await helperClose();
      } catch { /* the bus may not be up yet */ }
    };
    void tick();
    const id = setInterval(tick, 1500);
    return () => {
      alive = false;
      clearInterval(id);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
    };
  }, []);

  return null;
}
