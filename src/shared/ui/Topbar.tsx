import { Breadcrumb, Input } from "@proxyshard/shardx-ui-kit";
import { SearchIcon } from "../icons";
import { useT } from "../i18n";

/// Page header — UI-kit Breadcrumb + an optional search Input.
/// Crumbs are English source strings and get translated here, so pages can
/// keep passing literals. Omit `search`/`onSearch` on pages with nothing to
/// search: the box is hidden rather than rendered as a dead control.
export function Topbar({ crumbs, search, onSearch }: { crumbs: string[]; search?: string; onSearch?: (v: string) => void }) {
  const t = useT();
  const hasSearch = onSearch !== undefined;
  return (
    <div className="mb-4 flex items-center justify-between gap-4">
      <Breadcrumb items={crumbs.map((c) => ({ label: t(c) }))} />
      {hasSearch && (
        <div className="w-[320px]">
          <Input
            inputSize="small"
            placeholder={t("Search...")}
            leftIcon={<SearchIcon className="size-4" />}
            value={search ?? ""}
            onChange={(e) => onSearch(e.target.value)}
          />
        </div>
      )}
    </div>
  );
}
