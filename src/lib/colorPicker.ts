// 共享取色器：截图 overlay（C 键）与贴图窗口（Alt 键）共用。
// 背景图为物理像素；cssX/cssY 为 CSS 坐标，内部按 dpr 映射。

export interface ColorInfo {
  hex: string;
  r: number;
  g: number;
  b: number;
}

const sourceCache = new WeakMap<HTMLImageElement, { src: string; canvas: HTMLCanvasElement; data: ImageData }>();

/** 背景图像素缓存（取色与马赛克/模糊采样共用；按 <img> 节点 + src 失效）。
 *  图片还没解码完时 naturalWidth 为 0，getImageData(0,0,0,0) 会抛 IndexSizeError；
 *  覆盖层在 setImageSrc 后、<img> load 前画放大镜就会命中，React effect 抛错后整树被卸载（白屏）。
 *  所以未就绪时返回 null，由调用方按「暂无像素源」处理。 */
export function getPixelSource(img: HTMLImageElement): { canvas: HTMLCanvasElement; data: ImageData } | null {
  // 同一 <img> 节点会随历史回放/续拍换 src，缓存必须按 src 失效
  const cached = sourceCache.get(img);
  if (cached && cached.src === img.src) {
    return cached;
  }
  if (!img.naturalWidth || !img.naturalHeight) {
    return null;
  }
  const canvas = document.createElement('canvas');
  canvas.width = img.naturalWidth;
  canvas.height = img.naturalHeight;
  const ctx = canvas.getContext('2d', { willReadFrequently: true })!;
  ctx.drawImage(img, 0, 0);
  const entry = { src: img.src, canvas, data: ctx.getImageData(0, 0, canvas.width, canvas.height) };
  sourceCache.set(img, entry);
  return entry;
}


export function toHex(r: number, g: number, b: number): string {
  const h = (v: number) => v.toString(16).padStart(2, '0');
  return `#${h(r)}${h(g)}${h(b)}`.toUpperCase();
}

// 读取 CSS 坐标处像素颜色
export function pickColorFromImage(
  img: HTMLImageElement,
  cssX: number,
  cssY: number,
  dpr: number
): ColorInfo | null {
  const src = getPixelSource(img);
  if (!src) return null;
  const { data } = src;
  const px = Math.round(cssX * dpr);
  const py = Math.round(cssY * dpr);
  if (px < 0 || py < 0 || px >= data.width || py >= data.height) return null;
  const i = (py * data.width + px) * 4;
  const r = data.data[i], g = data.data[i + 1], b = data.data[i + 2];
  return { hex: toHex(r, g, b), r, g, b };
}

// 放大镜：在 ctx 上绘制光标周围像素网格 + 中心框 + 颜色信息
export function drawLoupe(
  ctx: CanvasRenderingContext2D,
  img: HTMLImageElement,
  cssX: number,
  cssY: number,
  opts: { dpr: number; cssW: number; cssH: number; grid?: number; zoom?: number }
) {
  const grid = opts.grid ?? 15;      // 网格像素数（奇数）
  const zoom = opts.zoom ?? 10;      // 每源像素的屏幕像素
  const dpr = opts.dpr;
  const half = Math.floor(grid / 2);

  const src = getPixelSource(img);
  if (!src) return;
  const { data } = src;
  const srcX = Math.round(cssX * dpr);
  const srcY = Math.round(cssY * dpr);
  const at = (sx: number, sy: number): [number, number, number] | null => {
    if (sx < 0 || sy < 0 || sx >= data.width || sy >= data.height) return null;
    const i = (sy * data.width + sx) * 4;
    return [data.data[i], data.data[i + 1], data.data[i + 2]];
  };

  // 放大镜窗体（防越界翻转）
  const boxW = grid * zoom;
  const boxH = boxW + 34; // 底部信息条
  const gap = 16;
  let bx = Math.round(cssX) + gap;
  let by = Math.round(cssY) + gap;
  if (bx + boxW > opts.cssW - 8) bx = Math.round(cssX) - gap - boxW;
  if (by + boxH > opts.cssH - 8) by = Math.round(cssY) - gap - boxH;

  ctx.save();

  // 背景
  ctx.fillStyle = 'rgba(0,0,0,0.85)';
  ctx.beginPath();
  ctx.roundRect(bx, by, boxW, boxH, 6);
  ctx.fill();

  // 像素网格（越界画黑）
  for (let gy = 0; gy < grid; gy++) {
    for (let gx = 0; gx < grid; gx++) {
      const c = at(srcX - half + gx, srcY - half + gy);
      ctx.fillStyle = c ? `rgb(${c[0]},${c[1]},${c[2]})` : '#111';
      ctx.fillRect(bx + gx * zoom, by + gy * zoom, zoom, zoom);
    }
  }

  // 中心像素描边
  ctx.strokeStyle = '#FFFFFF';
  ctx.lineWidth = 1;
  ctx.strokeRect(bx + half * zoom + 0.5, by + half * zoom + 0.5, zoom - 1, zoom - 1);

  // 信息条：色块 + HEX + RGB
  const info = pickColorFromImage(img, cssX, cssY, dpr);
  if (info) {
    ctx.fillStyle = info.hex;
    ctx.fillRect(bx + 8, by + boxW + 8, 18, 18);
    ctx.strokeStyle = 'rgba(255,255,255,0.6)';
    ctx.strokeRect(bx + 8.5, by + boxW + 8.5, 17, 17);
    ctx.fillStyle = '#FFFFFF';
    ctx.font = '11px monospace';
    ctx.textBaseline = 'middle';
    ctx.fillText(`${info.hex}  ${info.r},${info.g},${info.b}`, bx + 32, by + boxW + 17);
  }

  ctx.restore();
}

// 常驻放大镜（截图层左下角）：固定卡片 + 像素网格 + 中心色 HEX/RGB。
// 取色模式仍用跟手放大镜 drawLoupe；这里是「随时知道光标下是什么颜色」的那块。
export function drawMagnifier(
  ctx: CanvasRenderingContext2D,
  img: HTMLImageElement | null,
  cssX: number,
  cssY: number,
  opts: { cssW: number; cssH: number; dpr: number; margin?: number }
) {
  const margin = opts.margin ?? 16;
  const pad = 8;
  const grid = 12;
  const zoom = 10;
  const boxW = grid * zoom;
  const boxH = boxW + 40;
  const cardW = boxW + pad * 2;
  const cardH = boxH + pad * 2;
  const bx = margin;
  const by = opts.cssH - cardH - margin;

  ctx.save();
  ctx.fillStyle = 'rgba(28,28,30,0.78)';
  ctx.beginPath();
  ctx.roundRect(bx, by, cardW, cardH, 10);
  ctx.fill();

  const gx = bx + pad;
  const gy = by + pad;

  if (!img) {
    ctx.fillStyle = 'rgba(255,255,255,0.5)';
    ctx.font = '11px monospace';
    ctx.textBaseline = 'middle';
    ctx.fillText('—', gx + 4, gy + boxW / 2);
    ctx.restore();
    return;
  }

  const src = getPixelSource(img);
  if (!src) {
    // 图片还没解码完：先留空卡片，下一次光标移动/图片就绪后会重画
    ctx.restore();
    return;
  }
  const { data } = src;
  const half = Math.floor(grid / 2);
  const srcX = Math.round(cssX * opts.dpr);
  const srcY = Math.round(cssY * opts.dpr);
  const at = (sx: number, sy: number): [number, number, number] | null => {
    if (sx < 0 || sy < 0 || sx >= data.width || sy >= data.height) return null;
    const i = (sy * data.width + sx) * 4;
    return [data.data[i], data.data[i + 1], data.data[i + 2]];
  };

  for (let y = 0; y < grid; y++) {
    for (let x = 0; x < grid; x++) {
      const c = at(srcX - half + x, srcY - half + y);
      ctx.fillStyle = c ? `rgb(${c[0]},${c[1]},${c[2]})` : '#111';
      ctx.fillRect(gx + x * zoom, gy + y * zoom, zoom, zoom);
    }
  }

  // 中心像素框
  ctx.strokeStyle = '#FFFFFF';
  ctx.lineWidth = 1;
  ctx.strokeRect(gx + half * zoom + 0.5, gy + half * zoom + 0.5, zoom - 1, zoom - 1);

  // 信息条：第一行色块 + HEX，第二行 RGB
  const info = pickColorFromImage(img, cssX, cssY, opts.dpr);
  const infoY = gy + boxW + 12;
  if (info) {
    ctx.fillStyle = info.hex;
    ctx.fillRect(gx, infoY - 6, 12, 12);
    ctx.strokeStyle = 'rgba(255,255,255,0.5)';
    ctx.strokeRect(gx + 0.5, infoY - 5.5, 11, 11);
    ctx.fillStyle = '#FFFFFF';
    ctx.font = '10px "SF Mono", Consolas, monospace';
    ctx.textBaseline = 'middle';
    ctx.fillText(info.hex, gx + 18, infoY);
    ctx.fillStyle = 'rgba(255,255,255,0.75)';
    ctx.fillText(`RGB ${info.r}, ${info.g}, ${info.b}`, gx, infoY + 16);
  }
  ctx.restore();
}
