import { useEffect, useRef, useState } from "react";
import { Button, Checkbox, Modal, Select, Textarea } from "@proxyshard/shardx-ui-kit";
import Badge from "../../../shared/ui/Badge";
import { RefreshIcon, SparkleIcon } from "../../../shared/icons";
import { CountryFlag } from "../../../shared/ui/CountryFlag";
import { toast } from "../../../shared/model/toast";
import { useT } from "../../../shared/i18n";
import type { ProxyEntry, BulkRowState } from "../../../entities/proxy";
import { proxyAiParse, proxyBulkParse, proxyBulkSave, proxyFullTest } from "../../../entities/proxy";

export function ProxyBulkImporter({ onClose }: { onClose: () => void }) {
  const t = useT();
  const [text, setText] = useState("");
  const [kind, setKind] = useState<ProxyEntry["kind"]>("socks5");
  const [rows, setRows] = useState<BulkRowState[]>([]);
  // Which recognizer produced the visible rows — "ai" when AI converted them.
  const [busy, setBusy] = useState<"ai" | "builtin" | null>(null);
  const [source, setSource] = useState<"ai" | "builtin" | null>(null);
  const [testBusy, setTestBusy] = useState(false);
  // onPaste arms this; the text effect then auto-recognizes exactly once.
  const [pasteArmed, setPasteArmed] = useState(false);
  // Warn about a missing AI gateway only once per dialog session.
  const aiWarned = useRef(false);

  // Paste → automatic recognition (AI first; falls back to the built-in
  // parser when the AI gateway is off or unreachable).
  useEffect(() => {
    if (!pasteArmed || !text.trim()) return;
    setPasteArmed(false);
    const t = setTimeout(() => void parse("auto"), 60);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pasteArmed, text]);

  const parse = async (mode: "auto" | "ai" | "builtin") => {
    if (!text.trim()) { toast.err(t("Nothing to parse")); return; }
    setBusy(mode === "builtin" ? "builtin" : "ai");
    try {
      let parsed: ProxyEntry[] | null = null;
      let src: "ai" | "builtin" = "builtin";
      if (mode !== "builtin") {
        try {
          parsed = await proxyAiParse(text);
          src = "ai";
        } catch (e) {
          if (mode === "ai") { // explicit AI button: surface the failure
            toast.err(String(e));
            return;
          }
          // Auto path: fall back to the built-in parser; tell once.
          if (!aiWarned.current) {
            aiWarned.current = true;
            toast.info(t("AI recognition is not configured or failed — used the built-in parser. Enable it in Settings → AI Gateway."));
          }
        }
      }
      if (!parsed || parsed.length === 0) {
        parsed = await proxyBulkParse(text, kind);
        if (parsed.length === 0) { toast.err(t("No valid proxy lines found")); return; }
        src = "builtin";
      }
      setSource(src);
      setRows(parsed.map((e) => ({ entry: e, selected: true, status: "idle" })));
    } catch (e) { toast.err(String(e)); }
    finally { setBusy(null); }
  };

  const testOne = async (idx: number) => {
    setRows((rs) => rs.map((r, i) => i === idx ? { ...r, status: "testing" } : r));
    const entry = rows[idx]?.entry;
    if (!entry) return;
    try {
      const snap = await proxyFullTest(entry);
      setRows((rs) => rs.map((r, i) =>
        i === idx
          ? {
            ...r,
            status: snap.tcp_ms != null ? "ok" : "fail",
            tcp_ms: snap.tcp_ms,
            udp_ms: snap.udp_ms,
            country: snap.country_code || r.country,
            entry: { ...r.entry, country: snap.country_code || r.entry.country },
          }
          : r,
      ));
    } catch (e) {
      setRows((rs) => rs.map((r, i) => i === idx ? { ...r, status: "fail", error: String(e) } : r));
    }
  };

  const testAll = async () => {
    setTestBusy(true);
    const CONCURRENCY = 5;
    const queue = rows.map((_, i) => i);
    let cursor = 0;
    await Promise.all(
      Array.from({ length: Math.min(CONCURRENCY, queue.length) }, async () => {
        while (cursor < queue.length) {
          const i = queue[cursor++];
          if (i == null) break;
          await testOne(i);
        }
      }),
    );
    setTestBusy(false);
  };

  const saveSelected = async () => {
    const entries = rows.filter((r) => r.selected).map((r) => r.entry);
    if (entries.length === 0) { toast.err(t("Nothing selected")); return; }
    try {
      const n = await proxyBulkSave(entries);
      toast.ok(n === 1 ? t("Imported {n} proxy", { n }) : t("Imported {n} proxies", { n }));
      onClose();
    } catch (e) { toast.err(String(e)); }
  };

  const allSel = rows.length > 0 && rows.every((r) => r.selected);
  const selCount = rows.filter((r) => r.selected).length;

  return (
    <Modal
      open
      onClose={onClose}
      title={t("Bulk import proxies")}
      maxWidthClassName="max-w-[750px]"
      footer={
        <div className="flex items-center justify-end gap-2">
          <Button variant="neutral" mode="stroke" size="small" onClick={onClose}>{t("Cancel")}</Button>
          {rows.length === 0 ? (
            <>
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                leftIcon={<SparkleIcon className="size-4" />}
                onClick={() => parse("ai")}
                disabled={busy != null}
                isLoading={busy === "ai"}
              >
                {busy === "ai" ? t("AI recognizing…") : t("AI recognize")}
              </Button>
              <Button variant="primary" mode="filled" size="small" onClick={() => parse("builtin")} disabled={busy != null} isLoading={busy === "builtin"}>
                {t("Parse →")}
              </Button>
            </>
          ) : (
            <Button variant="primary" mode="filled" size="small" onClick={saveSelected}>
              {t("Import {n}", { n: selCount })}
            </Button>
          )}
        </div>
      }
    >
      <div className="flex min-h-0 flex-col gap-3">
        {rows.length === 0 ? (
          <>
            <Select
              label={t("Default type (used when a line has no scheme)")}
              size="small"
              value={kind}
              onChange={(v) => setKind(v as ProxyEntry["kind"])}
              options={[
                { value: "socks5", label: "SOCKS5" },
                { value: "http", label: "HTTP" },
                { value: "https", label: "HTTPS" },
              ]}
            />
            <Textarea
              label={t("Paste one proxy per line")}
              rows={12}
              className="mono"
              value={text}
              onChange={(e) => setText(e.target.value)}
              onPaste={() => setPasteArmed(true)}
              placeholder={`socks5://user:pass@host:1080
user:pass@host:1080
host:1080:user:pass     # country=PL
host:8080               # no auth
# lines starting with # are ignored`}
            />
            <p className="m-0 text-paragraph-xs text-text-soft-400">
              {t("Paste any format and it is recognized automatically — AI converts loose text (URLs, host:port:user:pass, JSON, human descriptions) into structured proxies. If AI is not configured it falls back to the built-in formats.")}
            </p>
            <p className="m-0 text-paragraph-xs text-text-soft-400">
              {t("Duplicates (same host:port:user) are skipped on save.")}
            </p>
          </>
        ) : (
          <>
            <div className="flex items-center gap-3 pb-1.5">
              <Checkbox
                checked={allSel}
                label={`${selCount} of ${rows.length} selected`}
                onChange={(e) =>
                  setRows((rs) => rs.map((r) => ({ ...r, selected: e.target.checked })))
                }
              />
              {source === "ai" && (
                <Badge color="primary" variant="light" size="small" title="Recognized by AI">
                  AI
                </Badge>
              )}
              <div className="ml-auto flex gap-1.5">
                <Button variant="neutral" mode="stroke" size="2xsmall" onClick={() => setRows([])}>{t("← Back")}</Button>
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="2xsmall"
                  leftIcon={<RefreshIcon className="size-3.5" />}
                  onClick={testAll}
                  disabled={testBusy}
                  isLoading={testBusy}
                >
                  {testBusy ? t("Testing…") : t("Test all")}
                </Button>
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="2xsmall"
                  onClick={() =>
                    setRows((rs) =>
                      rs.map((r) => ({ ...r, selected: r.status === "ok" }))
                    )
                  }
                  title={t("Tick only proxies whose latest test succeeded")}
                >
                  ✓ {t("Keep working only")}
                </Button>
              </div>
            </div>
            <div className="max-h-[380px] overflow-y-auto py-2  overflow-x-hidden rounded-lg bg-bg-white-0 ring-1 ring-inset ring-stroke-soft-200">
              {rows.map((r, i) => (
                <div
                  key={`${r.entry.host}:${r.entry.port}:${i}`}
                  className={`import-cols border-b border-stroke-soft-200 px-2.5 py-1.5 text-paragraph-xs last:border-b-0${r.status === "ok" ? " bg-success-alpha-16/20" : r.status === "fail" ? " bg-error-alpha-16/20 opacity-85" : ""}`}
                >
                  <Checkbox
                    checked={r.selected}
                    onChange={() =>
                      setRows((rs) => rs.map((x, j) => j === i ? { ...x, selected: !x.selected } : x))
                    }
                  />
                  <Badge
                    size="small"
                    variant="filled"
                    color={r.entry.kind === "socks5" ? "primary" : r.entry.kind === "http" ? "gray" : "success"}
                  >
                    {r.entry.kind.toUpperCase()}
                  </Badge>
                  <span className="mono min-w-0 overflow-hidden text-ellipsis whitespace-nowrap text-paragraph-xs text-text-strong-950" title={`${r.entry.host}:${r.entry.port}${r.entry.username ? " @" + r.entry.username : ""}`}>
                    {r.entry.host}:{r.entry.port}
                    {r.entry.username && <span className="text-text-soft-400"> · {r.entry.username}</span>}
                  </span>
                  <div className="inline-flex items-center justify-end gap-1.5">
                    {r.status === "idle" && <span className="text-text-soft-400">{t("not tested")}</span>}
                    {r.status === "testing" && <span className="text-text-soft-400">{t("testing…")}</span>}
                    {r.status === "ok" && (
                      <>
                        <Badge color="success" variant="filled" size="small" title={`TCP ${r.tcp_ms} ms`}>{t("Active")}</Badge>
                        {r.entry.kind === "socks5" && r.udp_ms != null && (
                          <Badge color="primary" variant="filled" size="small" title={`UDP relay works (${r.udp_ms} ms)`}>{t("UDP")}</Badge>
                        )}
                        {r.country && (
                          <>
                            <CountryFlag cc={r.country} />
                            <span className="text-text-sub-600">{r.country}</span>
                          </>
                        )}
                      </>
                    )}
                    {r.status === "fail" && (
                      <Badge color="error" variant="filled" size="small" title={r.error}>{t("Failed")}</Badge>
                    )}
                  </div>
                  <Button
                    variant="neutral"
                    mode="stroke"
                    size="2xsmall"
                    onlyIcon
                    onClick={() => testOne(i)}
                    disabled={r.status === "testing"}
                    title={t("Test this row")}
                    leftIcon={<RefreshIcon className="size-3.5" />}
                  />
                </div>
              ))}
            </div>
          </>
        )}
      </div>
    </Modal>
  );
}
