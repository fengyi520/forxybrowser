/// Fingerprint template library — mirrors `src-tauri/src/fingerprint_templates.rs`
/// (the summary shape returned by `fingerprint_template_list`).

export type FingerprintTemplateSummary = {
  id: string;
  /** Human label, e.g. "fb-win131-asia". */
  label: string;
  /** OS the fingerprint emulates: "Windows" / "macOS" / "Linux". */
  platform: string;
  /** Chrome major version, e.g. "131". */
  chrome_major: string;
  timezone: string;
  /** GPU renderer string (descriptive only). */
  gpu: string;
  notes: string;
  /** UTC RFC3339. */
  created_at: string;
};
