import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useT } from "../shared/i18n";
import type { NetworkChain } from "../shared/types";

const hopClass: Record<string, string> = {
  local: "text-text-soft-400",
  system_proxy: "text-text-sub-600",
  browser_proxy: "text-primary-base",
  target: "text-text-strong-950",
};

/** Live view of the path browser traffic takes (Settings -> Network), shown
 *  above the profile table so a quick glance answers "am I on a proxy right
 *  now?" before launching anything. */
export function NetworkChainCard() {
  const t = useT();
  const [chain, setChain] = useState<NetworkChain | null>(null);

  useEffect(() => {
    let on = true;
    invoke<NetworkChain>("network_chain")
      .then((c) => {
        if (on) setChain(c);
      })
      .catch(() => {});
    return () => {
      on = false;
    };
  }, []);

  if (!chain) return null;

  return (
    <div className="mb-4 rounded-lg bg-bg-white-0 px-4 py-3.5 ring-1 ring-inset ring-stroke-soft-200 shadow-[var(--shadow-xs)]">
      <div className="text-subheading-2xs text-text-soft-400">{t("Network chain")}</div>
      <div className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1.5">
        {chain.hops.map((hop, i) => (
          <div key={`${hop.kind}-${i}`} className="flex items-center gap-x-2">
            {i > 0 && <span className="text-text-soft-400">{"\u2192"}</span>}
            <span className={`text-label-xs ${hopClass[hop.kind] ?? "text-text-strong-950"}`}>
              {t(hop.label)}
            </span>
            {hop.detail && (
              <span className="font-mono text-paragraph-xs text-text-soft-400">{hop.detail}</span>
            )}
          </div>
        ))}
      </div>
      {(chain.note || chain.bound_note) && (
        <p className="m-0 mt-2 text-paragraph-xs text-text-soft-400">
          {chain.note ? t(chain.note) : null}
          {chain.note && chain.bound_note ? " " : null}
          {chain.bound_note ? t(chain.bound_note) : null}
        </p>
      )}
    </div>
  );
}
