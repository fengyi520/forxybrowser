import { useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Badge, EmptyState, Panel } from "../../shared/ui";
import { RestoreIcon, TimerIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useWorkflows } from "../../entities/workflow";
import { shortStamp } from "./index";

/// Saved graph snapshots. Every edit pushes one automatically; this is where a
/// named checkpoint is taken and where a bad edit is rolled back from.
export function VersionsPanel() {
  const t = useT();
  const wf = useWorkflows((s) => s.draft)!;
  const versionPush = useWorkflows((s) => s.versionPush);
  const versionRestore = useWorkflows((s) => s.versionRestore);
  const versionDelete = useWorkflows((s) => s.versionDelete);

  const [label, setLabel] = useState("");
  const [note, setNote] = useState("");

  const versions = [...wf.versions].reverse();

  return (
    <Panel className="max-h-72 overflow-y-auto">
      <div className="flex flex-wrap items-end gap-2 border-b border-stroke-soft-200 p-3">
        <input
          value={label}
          onChange={(e) => setLabel(e.target.value)}
          placeholder={t("checkpoint label")}
          className="h-8 min-w-[140px] rounded-lg border border-stroke-soft-200 bg-bg-white-0 px-2 text-label-xs outline-none"
        />
        <input
          value={note}
          onChange={(e) => setNote(e.target.value)}
          placeholder={t("note (optional)")}
          className="h-8 min-w-[160px] flex-1 rounded-lg border border-stroke-soft-200 bg-bg-white-0 px-2 text-label-xs outline-none"
        />
        <Button
          variant="neutral"
          mode="stroke"
          size="xsmall"
          onClick={() => {
            void versionPush(label, note);
            setLabel("");
            setNote("");
          }}
        >
          {t("Save checkpoint")}
        </Button>
      </div>

      {versions.length === 0 ? (
        <EmptyState
          icon={<TimerIcon className="size-5" />}
          title={t("No versions kept")}
          description={t("One is snapshotted automatically whenever the graph changes, so a bad edit can always be rolled back.")}
        />
      ) : (
        <ul className="divide-y divide-stroke-soft-200">
          {versions.map((v) => (
            <li key={v.id} className="flex items-center gap-2 px-3 py-2">
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2">
                  <span className="truncate text-label-xs text-text-strong-950">{v.label}</span>
                  <Badge color="gray" variant="lighter" size="small">
                    {v.node_count} {t("nodes")} · {v.edge_count} {t("links")}
                  </Badge>
                </div>
                <p className="text-[11px] text-text-soft-400">
                  {v.created_at ? shortStamp(v.created_at) : ""}
                  {v.note ? ` · ${v.note}` : ""}
                </p>
              </div>
              <Button
                variant="neutral"
                mode="stroke"
                size="xsmall"
                leftIcon={<RestoreIcon className="size-4" />}
                onClick={() => void versionRestore(v.id)}
              >
                {t("Restore")}
              </Button>
              <Button variant="neutral" mode="ghost" size="xsmall" onClick={() => void versionDelete(v.id)}>
                {t("Drop")}
              </Button>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  );
}
