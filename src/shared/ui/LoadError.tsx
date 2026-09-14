import { Button } from "@proxyshard/shardx-ui-kit";
import { Alert } from "@proxyshard/shardx-ui-kit";
import { useT } from "../i18n";

export function LoadError({
  message,
  onRetry,
  className = "",
}: {
  message: string;
  onRetry?: () => void;
  className?: string;
}) {
  const t = useT();
  return (
    <Alert status="error" variant="light" className={className}>
      <div className="flex flex-wrap items-center justify-between gap-3">
        <span className="break-all">{message}</span>
        {onRetry && (
          <Button variant="neutral" mode="stroke" size="xsmall" onClick={onRetry}>
            {t("Try again")}
          </Button>
        )}
      </div>
    </Alert>
  );
}
