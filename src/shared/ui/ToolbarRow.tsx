/// One-row toolbar: search field, filter controls and the primary action,
/// wrapping gracefully on narrow panes. Gives every list page the same
/// vertical rhythm and gap without hand-copying utility strings.
import type { HTMLAttributes } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";

export type ToolbarRowProps = HTMLAttributes<HTMLDivElement>;

export function ToolbarRow({ className, children, ...rest }: ToolbarRowProps) {
  return (
    <div className={cn("mb-3 flex flex-wrap items-center gap-2", className)} {...rest}>
      {children}
    </div>
  );
}
