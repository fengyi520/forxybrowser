import { describe, expect, it } from "vitest";
import {
  MAX_ATTACHMENTS,
  MAX_TEXT_CHARS,
  buildUserContent,
  formatBytes,
  hasImages,
  imageTooLarge,
  messageImageUrls,
  messageText,
  textAttachmentBlock,
  type Attachment,
} from "./media";

const img = (url = "data:image/png;base64,AAAA"): Attachment => ({
  kind: "image",
  name: "shot.png",
  bytes: 3,
  dataUrl: url,
});

const txt = (body = "hello"): Attachment => ({
  kind: "text",
  name: "notes.md",
  bytes: body.length,
  text: body,
});

describe("buildUserContent", () => {
  it("keeps plain text as a string (best history compatibility)", () => {
    expect(buildUserContent("hi there")).toBe("hi there");
    expect(buildUserContent("  hi  ")).toBe("hi");
  });

  it("builds content blocks once an attachment is present", () => {
    const parts = buildUserContent("这是什么？", [img()]);
    expect(Array.isArray(parts)).toBe(true);
    const blocks = parts as any[];
    expect(blocks[0]).toEqual({ type: "text", text: "这是什么？" });
    expect(blocks[1].type).toBe("image_url");
    expect(blocks[1].image_url.url).toContain("data:image/png;base64,");
  });

  it("inlines text attachments before the user text and images last", () => {
    const blocks = buildUserContent("看两个附件", [txt("a=1"), img()]) as any[];
    expect(blocks.map((b) => b.type)).toEqual(["text", "text", "image_url"]);
    expect(blocks[0].text).toContain("【附件 notes.md");
    expect(blocks[1].text).toBe("看两个附件");
  });

  it("sends an image-only message (no text) as a block array", () => {
    const blocks = buildUserContent("", [img()]) as any[];
    expect(blocks).toHaveLength(1);
    expect(blocks[0].type).toBe("image_url");
  });

  it("caps the attachment count", () => {
    const many = Array.from({ length: MAX_ATTACHMENTS + 3 }, (_, i) =>
      img(`data:image/png;base64,BBBB${i}`),
    );
    const blocks = buildUserContent("多图", many) as any[];
    expect(blocks.filter((b) => b.type === "image_url")).toHaveLength(MAX_ATTACHMENTS);
  });

  it("drops malformed attachments instead of emitting empty blocks", () => {
    const broken: Attachment = { kind: "image", name: "x.png", bytes: 0 };
    const blocks = buildUserContent("只有文字", [broken]) as any[];
    expect(blocks).toBe("只有文字");
  });
});

describe("message helpers", () => {
  it("reads text and image urls from either shape", () => {
    expect(messageText("plain")).toBe("plain");
    expect(messageText(undefined)).toBe("");
    const content = [
      { type: "text" as const, text: "看图" },
      { type: "image_url" as const, image_url: { url: "data:image/png;base64,ZZ" } },
    ];
    expect(messageText(content)).toBe("看图");
    expect(messageImageUrls(content)).toEqual(["data:image/png;base64,ZZ"]);
    expect(hasImages(content)).toBe(true);
    expect(hasImages("plain")).toBe(false);
  });
});

describe("attachment helpers", () => {
  it("labels text attachments with name and size, truncating long files", () => {
    const block = textAttachmentBlock("log.txt", 2048, "x".repeat(MAX_TEXT_CHARS + 10));
    expect(block).toContain("【附件 log.txt（2.0 KB）】");
    expect(block).toContain(`只保留前 ${MAX_TEXT_CHARS} 字符`);
  });

  it("flags images past the backend limit", () => {
    expect(imageTooLarge("data:image/png;base64," + "A".repeat(10))).toBe(false);
    expect(imageTooLarge("data:image/png;base64," + "A".repeat(5_600_001))).toBe(true);
  });

  it("formats bytes", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(3 * 1024 * 1024)).toBe("3.00 MB");
  });
});
