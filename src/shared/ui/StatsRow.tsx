/// Row of stat cards (Metric) under the page header. Replaces the four
/// identical `grid grid-cols-3 gap-[10px]` copies with one source of truth.
import type { ReactNode } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";

const colsClass = {
  2: "grid-cols-2",
  3: "grid-cols-3",
  4: "grid-cols-4",
  5: "grid-cols-5",
} as const;

export type StatsRowProps = {
  /** Number of stat cards in the row. */
  cols?: 2 | 3 | 4 | 5;
  children: ReactNode;
  className?: string;
};

export function StatsRow({ cols = 3, children, className }: StatsRowProps) {
  return (
    <div className={cn("mb-5 grid gap-3", colsClass[cols], className)}>
      {children}
    </div>
  );
}
