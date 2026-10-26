/// Card container in the redesign style: white surface, hairline ring, soft
/// shadow, clipped corners so a header's bottom border runs edge to edge.
/// Replaces the hand-copied
/// `overflow-hidden rounded-8 bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200`
/// wrapper found on every list/table card.
import type { HTMLAttributes } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";

export type PanelProps = HTMLAttributes<HTMLDivElement>;

export function Panel({ className, children, ...rest }: PanelProps) {
  return (
    <div
      className={cn(
        "overflow-hidden rounded-xl bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200",
        className,
      )}
      {...rest}
    >
      {children}
    </div>
  );
}
