import type { ReactNode } from "react";

export function EmptyState({
  icon,
  title,
  description,
  action,
  className = "",
}: {
  icon?: ReactNode;
  title: string;
  description?: string;
  action?: ReactNode;
  className?: string;
}) {
  return (
    <div className={`flex flex-col items-center gap-2.5 px-6 py-14 text-center ${className}`}>
      {icon && (
        <div className="grid size-14 place-items-center rounded-panel bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
          {icon}
        </div>
      )}
      <h3 className="m-0 text-label-sm text-text-strong-950">{title}</h3>
      {description && (
        <p className="m-0 max-w-[460px] text-paragraph-sm text-text-sub-600">{description}</p>
      )}
      {action && <div className="mt-2 flex flex-wrap justify-center gap-2">{action}</div>}
    </div>
  );
}
