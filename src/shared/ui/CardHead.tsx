/// Card header row: title + optional count badge on the left, actions on the
/// right, hairline divider underneath. Designed to sit directly inside a
/// `Panel` so its border spans the full card width.
import type { ReactNode } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";
import Badge from "./Badge";

export type CardHeadProps = {
  title: ReactNode;
  /** Item count rendered as a gray badge right after the title. */
  count?: number;
  /** Extra muted text after the title (e.g. a hint). */
  hint?: ReactNode;
  /** Optional leading icon rendered before the title. */
  icon?: ReactNode;
  actions?: ReactNode;
  className?: string;
};

export function CardHead({ title, count, hint, icon, actions, className }: CardHeadProps) {
  return (
    <div
      className={cn(
        "flex flex-wrap items-center gap-2 border-b border-stroke-soft-200 px-4 py-3",
        className,
      )}
    >
      {icon != null && <span className="grid place-items-center text-icon-soft-400">{icon}</span>}
      <h3 className="m-0 text-label-sm font-semibold text-text-strong-950">{title}</h3>
      {count !== undefined && (
        <Badge color="gray" variant="lighter" size="small">
          {count}
        </Badge>
      )}
      {hint != null && <span className="text-paragraph-xs text-text-soft-400">{hint}</span>}
      {actions != null && <div className="ml-auto flex flex-wrap items-center gap-2">{actions}</div>}
    </div>
  );
}
