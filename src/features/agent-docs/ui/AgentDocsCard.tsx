import { useEffect, useState } from "react";
import { Button, Input, Textarea } from "@proxyshard/shardx-ui-kit";
import { DocsIcon, AddIcon, DeleteIcon, UploadIcon } from "../../../shared/icons";
import { toast } from "../../../shared/model/toast";
import { useT } from "../../../shared/i18n";
import {
  docsList, docsAdd, docsRemove, docsPickAndReadFile,
  type AgentDoc, type AgentDocList,
} from "../../../entities/settings";

/** 从文件名推导标题：去掉扩展名、下划线转空格。 */
function titleFromPath(path: string): string {
  const name = path.split(/[\\/]/).pop() ?? "imported doc";
  return name.replace(/\.[^.]+$/, "").replace(/[_-]+/g, " ").trim() || "imported doc";
}

/** 文档索引导入：内置排错文档 + 用户从本地文件/粘贴导入的文档，Agent 通过
 *  docs_search 检索，故障时直接定位修复步骤。 */
export function AgentDocsCard() {
  const t = useT();
  const [data, setData] = useState<AgentDocList | null>(null);
  const [title, setTitle] = useState("");
  const [category, setCategory] = useState("");
  const [content, setContent] = useState("");
  const [busy, setBusy] = useState(false);

  const refresh = () => docsList().then(setData).catch(() => setData(null));
  useEffect(() => { refresh(); }, []);

  const resetForm = () => {
    setTitle("");
    setCategory("");
    setContent("");
  };

  const addDoc = async (input: { title: string; category: string; content: string }) => {
    setBusy(true);
    try {
      await docsAdd(input);
      toast.ok(t("Document added to the index."));
      resetForm();
      refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const importFile = async () => {
    setBusy(true);
    try {
      const file = await docsPickAndReadFile();
      if (!file) return;
      await addDoc({
        title: titleFromPath(file.path),
        category: t("File import"),
        content: file.content,
      });
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const removeDoc = async (id: string) => {
    setBusy(true);
    try {
      await docsRemove(id);
      toast.ok(t("Document removed."));
      refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const userDocs: AgentDoc[] = (data?.docs ?? []).filter((d) => d.source !== "builtin");

  return (
    <div className="flex flex-col gap-3">
      <p className="m-0 text-paragraph-xs text-text-soft-400">
        {t("The Agent keeps a searchable knowledge index. Builtin troubleshooting docs cover startup/proxy/CDP/network-intercept/AI-gateway errors; you can import your own Markdown/text notes (or paste them) so the Agent can locate the exact fix for your workflow instead of guessing. When you ask about an error, the Agent reads this index first.")}
      </p>

      <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border-subtle-300 bg-surface-subtle-50 px-3 py-2">
        <DocsIcon className="size-4 text-text-soft-400" />
        <span className="text-label-xs text-text-sub-600">
          {t("Builtin {v} docs", { v: String(data?.builtin_count ?? 0) })}
        </span>
        <span className="text-label-xs text-text-sub-600">·</span>
        <span className="text-label-xs text-text-sub-600">
          {t("Imported {v}", { v: String(data?.user_count ?? 0) })}
        </span>
      </div>

      <div className="flex flex-col gap-2 rounded-lg border border-border-subtle-300 p-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="text-label-xs text-text-strong-950">{t("Import a file")}</span>
          <Button
            variant="neutral"
            mode="stroke"
            size="small"
            leftIcon={<UploadIcon className="size-4" />}
            isLoading={busy}
            onClick={importFile}
          >
            {t("Import .md / .txt")}
          </Button>
        </div>
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("The file name becomes the document title and its content is indexed verbatim. Supported: .md, .mdx, .txt, .markdown.")}
        </p>
      </div>

      <div className="flex flex-col gap-2 rounded-lg border border-border-subtle-300 p-3">
        <span className="text-label-xs text-text-strong-950">{t("Or paste a note")}</span>
        <Input
          label={t("Title (required)")}
          inputSize="small"
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          placeholder={t("e.g. 登录 403 排查")}
        />
        <Input
          label={t("Category (optional)")}
          inputSize="small"
          value={category}
          onChange={(e) => setCategory(e.target.value)}
          placeholder={t("e.g. 代理 / AI 网关 / 网络拦截")}
        />
        <Textarea
          label={t("Content (required, plain text or Markdown)")}
          rows={5}
          value={content}
          onChange={(e) => setContent(e.target.value)}
          placeholder={t("Paste the doc body here; the Agent searches this text word for word.")}
        />
        <div className="flex justify-end">
          <Button
            variant="primary"
            mode="filled"
            size="small"
            leftIcon={<AddIcon className="size-4" />}
            isLoading={busy}
            disabled={!title.trim() || !content.trim()}
            onClick={() => addDoc({ title, category, content })}
          >
            {t("Add to index")}
          </Button>
        </div>
      </div>

      {userDocs.length > 0 && (
        <div className="flex flex-col gap-2">
          <span className="text-label-xs text-text-strong-950">{t("Imported documents")}</span>
          {userDocs.map((d) => (
            <div
              key={d.id}
              className="flex items-center justify-between gap-2 rounded-lg border border-border-subtle-300 px-3 py-2"
            >
              <div className="flex min-w-0 flex-col">
                <span className="truncate text-label-xs text-text-strong-950">{d.title}</span>
                <span className="truncate text-paragraph-xs text-text-soft-400">
                  {d.category || t("No category")}
                </span>
              </div>
              <Button
                variant="neutral"
                mode="ghost"
                size="xsmall"
                leftIcon={<DeleteIcon className="size-3.5" />}
                onClick={() => removeDoc(d.id)}
              >
                {t("Delete")}
              </Button>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
