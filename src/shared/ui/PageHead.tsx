/// Page header block: title + description on the left, action buttons on the
/// right. Replaces the 23 hand-rolled "mb-3.5 flex items-end justify-between"
/// copies so spacing/typography stay in lockstep with the redesign mockups.
import type { ReactNode } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";

export type PageHeadProps = {
  title: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  className?: string;
};

export function PageHead({ title, description, actions, className }: PageHeadProps) {
  return (
    <div className={cn("mb-4 flex flex-wrap items-end justify-between gap-x-4 gap-y-3", className)}>
      <div className="min-w-0">
        <h1 className="m-0 text-title-h5 text-text-strong-950">{title}</h1>
        {description != null && (
          <p className="mt-1 max-w-[70ch] text-paragraph-xs text-text-soft-400">{description}</p>
        )}
      </div>
      {actions != null && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
    </div>
  );
}
