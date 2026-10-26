import { useEffect, useMemo, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { PageHead, Panel } from "../../shared/ui";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { AddIcon, DeleteIcon, FolderIcon, GlobeIcon, NavExtensionsIcon } from "../../shared/icons";
import { Field } from "../../shared/ui/Field";
import { useExtensions, type ExtensionEntry } from "../../entities/extension";
import { fmtBytes } from "../../shared/lib/utils";

function Card({ e }: { e: ExtensionEntry }) {
  const remove = useExtensions((s) => s.remove);
  return (
    <Panel className="flex flex-col gap-2.5 p-3.5">
      <div className="flex items-start gap-2.5">
        {e.icon ? (
          <img src={e.icon} alt="" className="size-10 shrink-0 rounded-lg object-contain" />
        ) : (
          <div className="grid size-10 shrink-0 place-items-center rounded-lg bg-primary-alpha-10 text-primary-base">
            <NavExtensionsIcon className="size-5" />
          </div>
        )}
        <div className="min-w-0 flex-1">
          <h3 className="m-0 truncate text-label-xs text-text-strong-950" title={e.name}>{e.name}</h3>
          <div className="mt-0.5 flex items-center gap-1.5 text-paragraph-xs text-text-soft-400">
            {e.version && <span>v{e.version}</span>}
            <span>·</span>
            <span>{fmtBytes(e.size_bytes)}</span>
          </div>
        </div>
      </div>
      <p className="m-0 line-clamp-3 min-h-[2.4em] text-paragraph-xs text-text-sub-600">
        {e.description || <span className="text-text-soft-400">No description in the manifest.</span>}
      </p>
      <div className="flex justify-end">
        <Button
          variant="error"
          mode="ghost"
          size="2xsmall"
          leftIcon={<DeleteIcon className="size-3.5" />}
          onClick={() => remove(e)}
        >
          Remove
        </Button>
      </div>
    </Panel>
  );
}

/** Add by address: a Web Store page, a bare id, or a .crx / .zip link. */
function LinkDialog({ onClose }: { onClose: () => void }) {
  const [url, setUrl] = useState("");
  const busy = useExtensions((s) => s.busy);
  const importUrl = useExtensions((s) => s.importUrl);
  return (
    <DialogModal
      open
      onClose={onClose}
      title="Add from a link"
      confirmLabel={busy ? "Downloading…" : "Download"}
      onConfirm={() => importUrl(url)}
      isLoading={busy}
      isDisabled={busy || !url.trim()}
      cancelLabel="Cancel"
      onCancel={onClose}
    >
      <div className="flex w-[460px] flex-col gap-3 py-4">
        <Field
          label="Web Store page, extension id, or a .crx / .zip link"
          value={url}
          onChange={setUrl}
          placeholder="https://chromewebstore.google.com/detail/…"
          mono
        />
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          A Web Store page is not the file itself, so the id is taken out of the
          address and the extension fetched by it. Pasting just the id works too.
        </p>
      </div>
    </DialogModal>
  );
}

export function ExtensionsPage() {
  const init = useExtensions((s) => s.init);
  const items = useExtensions((s) => s.items);
  const busy = useExtensions((s) => s.busy);
  const search = useExtensions((s) => s.search);
  const setSearch = useExtensions((s) => s.setSearch);
  const importFiles = useExtensions((s) => s.importFiles);
  const importFolder = useExtensions((s) => s.importFolder);
  const linkOpen = useExtensions((s) => s.linkOpen);
  const setLinkOpen = useExtensions((s) => s.setLinkOpen);

  const reload = useExtensions((s) => s.reload);
  useEffect(() => { init(); }, [init]);
  // Pick up extensions added through the automation API.
  useStoreChanged(reload);

  const shown = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (e) => e.name.toLowerCase().includes(q) || e.description.toLowerCase().includes(q),
    );
  }, [items, search]);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Library", "Extensions"]} search={search} onSearch={setSearch} />

      <PageHead
        title="Extensions"
        description="Add from a link or a file, then pick per profile in the editor. Name, description and icon are read out of the extension itself, so what you see here is what the browser will load."
        actions={
          <>
            <Button
              variant="neutral" mode="stroke" size="small" disabled={busy}
              leftIcon={<FolderIcon className="size-4" />}
              onClick={importFolder}
            >
              Unpacked folder
            </Button>
            <Button
              variant="neutral" mode="stroke" size="small" disabled={busy}
              leftIcon={<GlobeIcon className="size-4" />}
              onClick={() => setLinkOpen(true)}
            >
              From link
            </Button>
            <Button
              variant="primary" mode="filled" size="small" disabled={busy} isLoading={busy}
              leftIcon={<AddIcon className="size-4" />}
              onClick={importFiles}
            >
              Add .crx / .zip
            </Button>
          </>
        }
      />

      {shown.length === 0 ? (
        <Panel className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
          <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
            <NavExtensionsIcon className="size-6" />
          </div>
          <h3 className="m-0 text-label-sm text-text-strong-950">
            {items.length === 0 ? "No extensions yet" : "Nothing matches that"}
          </h3>
          <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
            Paste a Web Store link and it downloads itself, or add a .crx, a .zip
            or a folder you unpacked yourself.
          </p>
        </Panel>
      ) : (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(260px,1fr))] gap-2.5 pb-6">
          {shown.map((e) => <Card key={e.id} e={e} />)}
        </div>
      )}

      {linkOpen && <LinkDialog onClose={() => setLinkOpen(false)} />}
    </section>
  );
}
