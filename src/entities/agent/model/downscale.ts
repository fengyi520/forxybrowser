/// 图片缩放：把用户拖进来/粘进来的图缩到视觉模型的有效分辨率附近再发。
/// 依赖 DOM（Image + canvas），所以不放 media.ts（那边要能在 node 里单测）。
///
/// 策略：
///   - 尺寸已经 ≤ MAX_IMAGE_SIDE 且体积不大 → 原样返回（保住 PNG 的清晰度，
///     验证码那种小图重新编码一次反而糊）；
///   - 需要缩放 → canvas 重绘；PNG 源优先再出 PNG，结果过大再退 JPEG。

import { MAX_IMAGE_SIDE } from "./media";

/// 超过这个字节数的图就算尺寸不大也重编码一次（控制请求体积/token）。
const RECODE_ABOVE_BYTES = 1_200_000;
/// 重编码结果超过这个字符数就换成 JPEG（约 2.6MB 原始数据）。
const JPEG_FALLBACK_ABOVE_CHARS = 3_500_000;

function loadImage(dataUrl: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("图片解码失败"));
    img.src = dataUrl;
  });
}

function drawScaled(img: HTMLImageElement, maxSide: number): HTMLCanvasElement {
  const scale = Math.min(1, maxSide / Math.max(img.naturalWidth, img.naturalHeight));
  const w = Math.max(1, Math.round(img.naturalWidth * scale));
  const h = Math.max(1, Math.round(img.naturalHeight * scale));
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("canvas 不可用");
  ctx.drawImage(img, 0, 0, w, h);
  return canvas;
}

/// 返回可直接作为 data URL 使用的图片，必要时缩放/重编码。
export async function downscaleImageDataUrl(dataUrl: string, maxSide = MAX_IMAGE_SIDE): Promise<string> {
  const estimated = Math.floor((dataUrl.length * 3) / 4);
  const img = await loadImage(dataUrl);
  const longSide = Math.max(img.naturalWidth, img.naturalHeight);
  const isPng = dataUrl.startsWith("data:image/png");
  if (longSide <= maxSide && estimated <= RECODE_ABOVE_BYTES) return dataUrl;

  const canvas = drawScaled(img, maxSide);
  let out = canvas.toDataURL(isPng ? "image/png" : "image/jpeg", 0.9);
  if (!out.startsWith("data:image/")) {
    out = canvas.toDataURL("image/jpeg", 0.85);
  }
  if (out.length > JPEG_FALLBACK_ABOVE_CHARS && !out.startsWith("data:image/jpeg")) {
    out = canvas.toDataURL("image/jpeg", 0.85);
  }
  return out;
}

/// 把剪贴板/文件选择里的 Blob 读成 data URL。
export function blobToDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("读取失败"));
    reader.readAsDataURL(blob);
  });
}
