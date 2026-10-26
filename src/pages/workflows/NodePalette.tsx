import { useMemo, useState } from "react";
import { Input, cn } from "@proxyshard/shardx-ui-kit";
import { Panel } from "../../shared/ui";
import { SearchIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useWorkflows } from "../../entities/workflow";
import { NODE_W } from "./Designer";

/// The node palette. Grouped the way the backend catalog groups them, so the
/// list here and the node kinds the executor implements cannot drift apart —
/// this renders whatever `workflow_node_catalog` returns.
export function NodePalette() {
  const t = useT();
  const catalog = useWorkflows((s) => s.catalog);
  const addNode = useWorkflows((s) => s.addNode);
  const wf = useWorkflows((s) => s.draft)!;
  const [query, setQuery] = useState("");
  const [openGroup, setOpenGroup] = useState<string | null>("Trigger");

  const grouped = useMemo(() => {
    const q = query.trim().toLowerCase();
    return catalog.groups
      .map((group) => ({
        group,
        nodes: catalog.nodes.filter(
          (n) =>
            n.group === group &&
            (!q ||
              n.label.toLowerCase().includes(q) ||
              n.kind.toLowerCase().includes(q) ||
              n.summary.toLowerCase().includes(q)),
        ),
      }))
      .filter((g) => g.nodes.length > 0);
  }, [catalog, query]);

  /// Drop a new node in a spot that is unlikely to sit on top of an existing
  /// one: below the lowest node, stepped to the right.
  const place = () => {
    if (wf.nodes.length === 0) return { x: 120, y: 160 };
    const lowest = wf.nodes.reduce((a, b) => (a.y > b.y ? a : b));
    return { x: lowest.x, y: lowest.y + 96 };
  };

  return (
    <Panel className="flex max-h-[560px] flex-col">
      <div className="border-b border-stroke-soft-200 p-2">
        <Input
          inputSize="small"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("Find a node…")}
          leftIcon={<SearchIcon className="size-3.5" />}
        />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {query.trim() ? (
          // A search shows a flat list: the grouping only helps when browsing.
          <ul>
            {grouped.flatMap((g) =>
              g.nodes.map((spec) => (
                <PaletteItem
                  key={spec.kind}
                  label={spec.label}
                  summary={spec.summary}
                  onAdd={() => addNode(spec.kind, place().x, place().y)}
                />
              )),
            )}
          </ul>
        ) : (
          grouped.map((g) => {
            const open = openGroup === g.group;
            return (
              <div key={g.group} className="border-b border-stroke-soft-200 last:border-0">
                <button
                  type="button"
                  className={cn(
                    "flex w-full items-center gap-1 px-3 py-2 text-left text-label-xs font-medium",
                    open ? "text-text-strong-950" : "text-text-sub-600",
                  )}
                  onClick={() => setOpenGroup(open ? null : g.group)}
                >
                  <span className={cn("text-text-soft-400 transition-transform", open && "rotate-90")}>›</span>
                  {t(g.group)}
                  <span className="ml-auto text-paragraph-xs text-text-soft-400">{g.nodes.length}</span>
                </button>
                {open && (
                  <ul>
                    {g.nodes.map((spec) => (
                      <PaletteItem
                        key={spec.kind}
                        label={spec.label}
                        summary={spec.summary}
                        onAdd={() => addNode(spec.kind, place().x, place().y)}
                      />
                    ))}
                  </ul>
                )}
              </div>
            );
          })
        )}
      </div>
      <p className="border-t border-stroke-soft-200 px-3 py-2 text-[11px] text-text-soft-400">
        {t("Nodes are {w}px wide on the canvas.", { w: NODE_W })}
      </p>
    </Panel>
  );
}

function PaletteItem({
  label,
  summary,
  onAdd,
}: {
  label: string;
  summary: string;
  onAdd: () => void;
}) {
  const t = useT();
  return (
    <li>
      <button
        type="button"
        title={t(summary)}
        className="flex w-full flex-col items-start px-3 py-1.5 text-left hover:bg-bg-weak-50"
        onClick={onAdd}
      >
        <span className="text-label-xs text-text-strong-950">{t(label)}</span>
        <span className="line-clamp-2 text-[11px] text-text-soft-400">{t(summary)}</span>
      </button>
    </li>
  );
}
