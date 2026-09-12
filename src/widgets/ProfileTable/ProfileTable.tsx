import { useEffect, useMemo, useState } from "react";
import { Checkbox, Pagination } from "@proxyshard/shardx-ui-kit";
import { ShardLogo } from "../../shared/icons";
import { useContextMenu } from "../../shared/hooks/useContextMenu";
import { useT } from "../../shared/i18n";
import {
  useProfile,
  useVisibleProfiles,
  useProxyMap,
} from "../../entities/profile";
import {
  FromTemplateButton,
  NewProfileButton,
} from "../../features/manage-profiles";
import { ProfileRow } from "./ProfileRow";
import { settingsGet, systemProxyDetect } from "../../entities/settings";
import type { NetworkEnvSnapshot } from "./networkChain";

const PAGE_SIZE = 20;

export function ProfileTable() {
  const t = useT();
  const selected = useProfile((s) => s.selected);
  const selectProfiles = useProfile((s) => s.selectProfiles);
  const expanded = useProfile((s) => s.expanded);
  const folder = useProfile((s) => s.folder);
  const search = useProfile((s) => s.search);
  const running = useProfile((s) => s.running);

  const visible = useVisibleProfiles();
  const proxyMap = useProxyMap();
  const ctx = useContextMenu();

  // One shared view of the global network environment for every row: the
  // Settings -> Network environment plus the live OS proxy, so the chain
  // icon renders without N per-row probes (system_proxy_detect is a registry
  // read, but settings load churns disk for the whole page otherwise).
  const [netEnv, setNetEnv] = useState<NetworkEnvSnapshot | null>(null);
  useEffect(() => {
    let alive = true;
    (async () => {
      const [s, sys] = await Promise.all([
        settingsGet().catch(() => null),
        systemProxyDetect().catch(() => null),
      ]);
      if (!alive) return;
      setNetEnv({
        mode: s?.network_mode ?? "direct",
        networkProxy: s?.network_proxy ?? null,
        sysProxy: sys ?? null,
      });
    })();
    return () => { alive = false; };
  }, []);

  // Pagination of the (filtered) profile list.
  const [page, setPage] = useState(1);
  const pageCount = Math.max(1, Math.ceil(visible.length / PAGE_SIZE));
  // Reset to page 1 when the filter changes; clamp if the list shrank.
  useEffect(() => { setPage(1); }, [folder, search]);
  useEffect(() => { if (page > pageCount) setPage(pageCount); }, [pageCount, page]);
  const paged = useMemo(
    () => visible.slice((page - 1) * PAGE_SIZE, page * PAGE_SIZE),
    [visible, page],
  );

  // Re-render every second so the uptime label ticks without re-fetching the
  // process list (which polls every 2s in the store).
  const [, setUptimeTick] = useState(0);
  useEffect(() => {
    if (Object.keys(running).length === 0) return;
    const h = setInterval(() => setUptimeTick((t) => t + 1), 1000);
    return () => clearInterval(h);
  }, [running]);

  // Scroll the expanded editor into view after the expand animation.
  useEffect(() => {
    if (!expanded || expanded === "__new__") return;
    const t = setTimeout(() => {
      const el = document.querySelector<HTMLElement>(".row-wrap.row-expanded .inline-editor");
      el?.scrollIntoView({ behavior: "smooth", block: "center" });
    }, 60);
    return () => clearTimeout(t);
  }, [expanded]);

  const allPageSelected = paged.length > 0 && paged.every((p) => selected.has(p.id));
  const anyPageSelected = paged.some((p) => selected.has(p.id));

  return (
    <>
      <div className="overflow-hidden rounded-lg bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className="t-cols border-b border-stroke-soft-200 bg-bg-weak-50 text-subheading-2xs text-text-soft-400">
          <div></div>
          <div>
            <Checkbox
              title="Select all on this page"
              // Header checkbox toggles only visible page rows; other pages preserved.
              checked={allPageSelected}
              indeterminate={anyPageSelected && !allPageSelected}
              onChange={(e) => selectProfiles(e.target.checked, paged)}
            />
          </div>
          <div>{t("Name")}</div>
          <div>{t("Status")}</div>
          <div>{t("Proxy")}</div>
          <div>{t("Notes")}</div>
          <div>{t("Time")}</div>
          <div>{t("Last run")}</div>
          <div></div>
        </div>
        {paged.map((p) => (
          <ProfileRow
            key={p.id}
            profile={p}
            proxy={p.proxy_id ? proxyMap[p.proxy_id] ?? null : null}
            netEnv={netEnv}
            onMenu={ctx.open}
          />
        ))}
        {visible.length === 0 && !expanded && (
          <div className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
            <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              <ShardLogo />
            </div>
            <h3 className="m-0 text-label-sm text-text-strong-950">{t("No profiles yet")}</h3>
            <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
              {t("Pick a fingerprint template to start from a curated real-Chrome snapshot, or build one from scratch.")}
            </p>
            <div className="mt-2 flex gap-2">
              <FromTemplateButton />
              <NewProfileButton />
            </div>
          </div>
        )}
      </div>
      {pageCount > 1 && (
        <div className="flex items-center justify-center py-3 pb-1">
          <Pagination
            page={page}
            totalPages={pageCount}
            asLinks={false}
            onPageChange={setPage}
            infoLabel={(p, total) => t("Page {p} of {total} · {n} profiles", { p, total, n: visible.length })}
          />
        </div>
      )}
      {ctx.node}
    </>
  );
}
