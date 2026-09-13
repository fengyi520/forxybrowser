import { useState } from "react";
import { DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useAccounts, ACCOUNT_STATUSES, type AccountEntry } from "../../entities/account";

const CUSTOM_MARKER = "__custom__";

const PLATFORM_PRESETS: { value: string; label: string }[] = [
  { value: "facebook.com", label: "Facebook" },
  { value: "google.com", label: "Google / Gmail" },
  { value: "amazon.com", label: "Amazon" },
  { value: "tiktok.com", label: "TikTok" },
  { value: "x.com", label: "X (Twitter)" },
  { value: "instagram.com", label: "Instagram" },
  { value: "youtube.com", label: "YouTube" },
  { value: "telegram.org", label: "Telegram" },
  { value: "discord.com", label: "Discord" },
  { value: "linkedin.com", label: "LinkedIn" },
  { value: "pinterest.com", label: "Pinterest" },
  { value: "reddit.com", label: "Reddit" },
  { value: "ebay.com", label: "eBay" },
  { value: "shopify.com", label: "Shopify" },
  { value: "paypal.com", label: "PayPal" },
  { value: "whatsapp.com", label: "WhatsApp" },
  { value: "shopee.com", label: "Shopee" },
  { value: "lazada.com", label: "Lazada" },
  { value: "douyin.com", label: "抖音 Douyin" },
  { value: "xiaohongshu.com", label: "小红书 Xiaohongshu" },
  { value: "taobao.com", label: "淘宝 Taobao" },
  { value: "pinduoduo.com", label: "拼多多 Pinduoduo" },
  { value: "weibo.com", label: "微博 Weibo" },
  { value: "zhihu.com", label: "知乎 Zhihu" },
  { value: "other", label: "Other" },
];

/// New / edit account dialog. Empty id = create.
export function AccountEditor({ initial, onClose }: { initial: AccountEntry; onClose: () => void }) {
  const t = useT();
  const [a, setA] = useState<AccountEntry>(initial);
  const [platformMode, setPlatformMode] = useState<"preset" | "custom">(
    PLATFORM_PRESETS.some((p) => p.value === initial.platform) ? "preset" : "custom",
  );

  const profiles = useAccounts((s) => s.profiles);
  const proxies = useAccounts((s) => s.proxies);
  const save = useAccounts((s) => s.save);

  const profileOptions = [
    { value: "", label: t("None") },
    ...profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
  ];
  const proxyOptions = [
    { value: "", label: t("None") },
    ...proxies.map((p) => ({ value: p.id, label: p.name || `${p.host}:${p.port}` })),
  ];
  const statusOptions = ACCOUNT_STATUSES.map((s) => ({ value: s, label: t(`Account status: ${s}`) }));

  const saveAccount = async () => {
    if (!a.account_name.trim()) {
      toast.err(t("The account needs a name"));
      return;
    }
    await save({
      ...a,
      account_name: a.account_name.trim(),
      platform: a.platform.trim() || "other",
      profile_id: a.profile_id || null,
      proxy_id: a.proxy_id || null,
      tags: String(a.tags ?? [])
        .split(",")
        .map((x) => x.trim())
        .filter(Boolean),
    });
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? t("Edit account") : t("New account")}
      confirmLabel={t("Save")}
      onConfirm={saveAccount}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <Select
          label={t("Platform")}
          size="small"
          value={platformMode === "preset" ? a.platform : CUSTOM_MARKER}
          onChange={(v) => {
            if (v === CUSTOM_MARKER) {
              setPlatformMode("custom");
            } else {
              setPlatformMode("preset");
              setA({ ...a, platform: v });
            }
          }}
          placeholder={t("Select a platform…")}
          isSearchable
          searchPlaceholder={t("Search platform or website…")}
          options={[
            ...PLATFORM_PRESETS,
            { value: CUSTOM_MARKER, label: t("Custom…") },
          ]}
        />
        {platformMode === "custom" && (
          <Field
            label={t("Custom platform / website")}
            value={a.platform}
            onChange={(v: string) => setA({ ...a, platform: v })}
            placeholder={t("e.g. example.com or your custom platform name")}
          />
        )}
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Use the same website format everywhere (e.g. facebook.com) so platform stats stay grouped.")}
        </p>
        <Field
          label={t("Account name")}
          value={a.account_name}
          onChange={(v: string) => setA({ ...a, account_name: v })}
          placeholder={t("Login email / handle / account name")}
        />
        <div className="grid grid-cols-2 gap-3">
          <Select
            label={t("Bound fingerprint profile")}
            size="small"
            value={a.profile_id ?? ""}
            onChange={(v) => setA({ ...a, profile_id: v || null })}
            options={profileOptions}
          />
          <Select
            label={t("Bound proxy")}
            size="small"
            value={a.proxy_id ?? ""}
            onChange={(v) => setA({ ...a, proxy_id: v || null })}
            options={proxyOptions}
          />
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Select
            label={t("Status")}
            size="small"
            value={a.status}
            onChange={(s) => setA({ ...a, status: s as AccountEntry["status"] })}
            options={statusOptions}
          />
          <Field
            label={t("Registered on")}
            type="date"
            value={a.registered_at ?? ""}
            onChange={(v: string) => setA({ ...a, registered_at: v || null })}
          />
        </div>
        <Field
          label={t("Tags")}
          value={(a.tags ?? []).join(", ")}
          onChange={(v: string) => setA({ ...a, tags: v ? v.split(",").map((x) => x.trim()) : [] })}
          placeholder={t("Comma-separated tags, e.g. ad, facebook, 2026-09")}
        />
        <Field
          label={t("Notes")}
          value={a.notes}
          onChange={(v: string) => setA({ ...a, notes: v })}
          placeholder={t("Source channel, notes…")}
        />
      </div>
    </DialogModal>
  );
}