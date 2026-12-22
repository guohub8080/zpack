/**
 * 纯内存离屏 Canvas 文字水印生成器：
 * 支持任意中文/Emoji/系统字体渲染为带抗锯齿透明通道的 PNG 原始字节，
 * 搭配 Tauri `createTransientPngBeside` + `cleanupFiles` 在任务结束即自动删除，零额外字体包依赖。
 */
export async function renderTextWatermarkPng(options: {
  text: string;
  fontSizePx?: number;
  color?: string;
  strokeColor?: string;
  angleDeg?: number;
}): Promise<Uint8Array> {
  const text = options.text.trim();
  if (!text) {
    throw new Error("水印文字不能为空");
  }
  const fontSize = Math.max(14, Math.min(200, Math.round(options.fontSizePx ?? 40)));
  const color = options.color?.trim() || "#ffffff";
  const strokeColor = options.strokeColor?.trim() || "rgba(15, 23, 42, 0.45)";
  const angleRad = ((options.angleDeg ?? 0) * Math.PI) / 180;

  const fontSpec = `600 ${fontSize}px -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif`;
  const measureCanvas = document.createElement("canvas");
  const measureCtx = measureCanvas.getContext("2d");
  if (!measureCtx) {
    throw new Error("无法初始化离屏画布");
  }
  measureCtx.font = fontSpec;
  const lines = text.split(/\r?\n/).filter((line) => line.length > 0);
  const lineHeight = Math.round(fontSize * 1.35);
  const maxWidth = Math.max(
    fontSize,
    ...lines.map((line) => Math.ceil(measureCtx.measureText(line).width)),
  );
  const blockHeight = Math.max(lineHeight, lines.length * lineHeight);
  const pad = Math.ceil(fontSize * 0.6);

  const cos = Math.abs(Math.cos(angleRad));
  const sin = Math.abs(Math.sin(angleRad));
  const rawW = maxWidth + pad * 2;
  const rawH = blockHeight + pad * 2;
  const canvasW = Math.max(16, Math.ceil(rawW * cos + rawH * sin));
  const canvasH = Math.max(16, Math.ceil(rawW * sin + rawH * cos));

  const canvas = document.createElement("canvas");
  canvas.width = canvasW;
  canvas.height = canvasH;
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    throw new Error("无法创建水印渲染上下文");
  }

  ctx.translate(canvasW / 2, canvasH / 2);
  if (angleRad !== 0) {
    ctx.rotate(angleRad);
  }
  ctx.font = fontSpec;
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.lineJoin = "round";
  ctx.lineWidth = Math.max(2, Math.round(fontSize * 0.08));
  ctx.strokeStyle = strokeColor;
  ctx.fillStyle = color;

  const startY = -((lines.length - 1) * lineHeight) / 2;
  for (let idx = 0; idx < lines.length; idx += 1) {
    const y = startY + idx * lineHeight;
    ctx.strokeText(lines[idx], 0, y);
    ctx.fillText(lines[idx], 0, y);
  }

  const blob = await new Promise<Blob>((resolve, reject) => {
    canvas.toBlob((result) => {
      if (result) {
        resolve(result);
      } else {
        reject(new Error("生成水印 PNG 失败"));
      }
    }, "image/png");
  });
  const buffer = await blob.arrayBuffer();
  canvas.width = 0;
  canvas.height = 0;
  return new Uint8Array(buffer);
}
