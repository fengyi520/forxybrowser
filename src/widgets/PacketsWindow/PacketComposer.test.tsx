// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import type { PacketRecord } from "../../entities/packets";
import { PacketComposer } from "./PacketComposer";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../shared/lib/clipboard", () => ({ clip: { write: vi.fn() } }));
vi.mock("../../shared/lib/toast", () => ({ toast: { ok: vi.fn(), err: vi.fn() } }));
vi.mock("@proxyshard/shardx-ui-kit", () => ({
  DialogModal: ({ children, onConfirm, isDisabled }: { children: React.ReactNode; onConfirm: () => void; isDisabled: boolean }) => <div>{children}<button disabled={isDisabled} onClick={onConfirm}>发送</button></div>,
  Button: ({ children, onClick, disabled }: { children: React.ReactNode; onClick: () => void; disabled?: boolean }) => <button disabled={disabled} onClick={onClick}>{children}</button>,
  Alert: ({ title }: { title: string }) => <div role="alert">{title}</div>,
  Input: ({ label, value, onChange }: { label: string; value: string; onChange: React.ChangeEventHandler<HTMLInputElement> }) => <label>{label}<input value={value} onChange={onChange} /></label>,
  Textarea: ({ label, value, onChange }: { label: string; value: string; onChange: React.ChangeEventHandler<HTMLTextAreaElement> }) => <label>{label}<textarea value={value} onChange={onChange} /></label>,
}));

const record: PacketRecord = {
  id: "packet-1", profile_id: "profile-1", method: "POST", url: "https://example.test/api",
  ts: "2026-12-04T00:00:00Z", type: "Fetch", status: 200, mime_type: "application/json", error: null,
  target_id: null, target_title: null, has_body: true, body_bytes: 2,
  request_headers: { "Content-Type": "application/json" }, post_data: '{"name":"{{literal}}"}',
  response_headers: {}, body_text: "{}", response_body_b64: null, body_truncated: false, encoded_data_length: 2,
};
beforeEach(() => { vi.mocked(invoke).mockReset(); vi.mocked(invoke).mockResolvedValue({ status: 200 }); });
afterEach(cleanup);

it("prefills captured payload and restores it after edits", () => {
  render(<PacketComposer profileId="profile-1" record={record} onClose={() => {}} />);
  const body = screen.getByLabelText(/请求载荷 Payload/) as HTMLTextAreaElement;
  expect(body.value).toBe(record.post_data);
  fireEvent.change(body, { target: { value: "edited" } });
  fireEvent.click(screen.getByRole("button", { name: "恢复原始请求" }));
  expect(body.value).toBe(record.post_data);
});
it("preserves whitespace-only payload when sending", async () => {
  render(<PacketComposer profileId="profile-1" record={{ ...record, post_data: " \n\t " }} onClose={() => {}} />);
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("replay_inline", expect.objectContaining({ body: " \n\t ", vars: null })));
});
it("blocks GET bodies with a visible explanation", () => {
  render(<PacketComposer profileId="profile-1" record={{ ...record, method: "GET" }} onClose={() => {}} />);
  expect(screen.getByRole("alert").textContent).toContain("GET / HEAD");
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  expect(invoke).not.toHaveBeenCalled();
});
it("shows backend fetch failures instead of an empty response", async () => {
  vi.mocked(invoke).mockResolvedValue({ error: "Failed to fetch" });
  render(<PacketComposer profileId="profile-1" record={record} onClose={() => {}} />);
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await waitFor(() => expect(screen.getByRole("alert").textContent).toBe("Failed to fetch"));
});
