import type { Annotation, FontFamily } from '../stores/snipasteStore';
import { getPixelSource } from './colorPicker';

// 从 SnipasteOverlay 提取的共享绘制引擎：截图 overlay 与贴图窗口共用。
// 所有函数在当前 canvas 变换下工作（CSS 坐标），调用方负责设置变换。
//
// `source` 是背景截图（<img>）：马赛克/模糊要从画面本身取色。预览画布上只有标注、
// 没有背景图，所以只能靠它采样；导出时也传同一张图，保证预览与成图一致。

export function drawAnnotation(
  ctx: CanvasRenderingContext2D,
  annotation: Annotation,
  source?: HTMLImageElement,
) {
  ctx.save();
  ctx.strokeStyle = annotation.color;
  ctx.fillStyle = annotation.color;
  ctx.lineWidth = annotation.strokeWidth || 3;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.globalAlpha = annotation.opacity ?? 1;

  switch (annotation.type) {
    case 'pen':
      drawPen(ctx, annotation);
      break;
    case 'line':
      drawLine(ctx, annotation);
      break;
    case 'arrow':
      drawArrow(ctx, annotation);
      break;
    case 'rectangle':
      drawRectangle(ctx, annotation);
      break;
    case 'ellipse':
      drawEllipse(ctx, annotation);
      break;
    case 'text':
      drawText(ctx, annotation);
      break;
    case 'mosaic':
      drawPixelated(ctx, annotation, source, 12);
      break;
    case 'highlighter':
      drawHighlighter(ctx, annotation);
      break;
    case 'blur':
      drawPixelated(ctx, annotation, source, 8);
      break;
  }

  ctx.restore();
}

// 画笔
function drawPen(ctx: CanvasRenderingContext2D, annotation: Annotation) {
  if (!annotation.points || annotation.points.length < 2) return;
  ctx.beginPath();
  ctx.moveTo(annotation.points[0].x, annotation.points[0].y);
  for (let i = 1; i < annotation.points.length; i++) {
    ctx.lineTo(annotation.points[i].x, annotation.points[i].y);
  }
  ctx.stroke();
}

// 直线
function drawLine(ctx: CanvasRenderingContext2D, annotation: Annotation) {
  if (annotation.endX === undefined || annotation.endY === undefined) return;
  ctx.beginPath();
  ctx.moveTo(annotation.x, annotation.y);
  ctx.lineTo(annotation.endX, annotation.endY);
  ctx.stroke();
}

// 箭头
function drawArrow(ctx: CanvasRenderingContext2D, annotation: Annotation) {
  if (annotation.endX === undefined || annotation.endY === undefined) return;
  const headLength = 15;
  const dx = annotation.endX - annotation.x;
  const dy = annotation.endY - annotation.y;
  const angle = Math.atan2(dy, dx);

  ctx.beginPath();
  ctx.moveTo(annotation.x, annotation.y);
  ctx.lineTo(annotation.endX, annotation.endY);
  ctx.stroke();

  ctx.beginPath();
  ctx.moveTo(annotation.endX, annotation.endY);
  ctx.lineTo(
    annotation.endX - headLength * Math.cos(angle - Math.PI / 6),
    annotation.endY - headLength * Math.sin(angle - Math.PI / 6)
  );
  ctx.moveTo(annotation.endX, annotation.endY);
  ctx.lineTo(
    annotation.endX - headLength * Math.cos(angle + Math.PI / 6),
    annotation.endY - headLength * Math.sin(angle + Math.PI / 6)
  );
  ctx.stroke();
}

// 矩形
function drawRectangle(ctx: CanvasRenderingContext2D, annotation: Annotation) {
  if (annotation.width === undefined || annotation.height === undefined) return;
  ctx.strokeRect(annotation.x, annotation.y, annotation.width, annotation.height);
}

// 椭圆（宽高可拖成负值）
function drawEllipse(ctx: CanvasRenderingContext2D, annotation: Annotation) {
  if (annotation.width === undefined || annotation.height === undefined) return;
  const rx = Math.abs(annotation.width) / 2;
  const ry = Math.abs(annotation.height) / 2;
  if (rx < 0.5 || ry < 0.5) return;
  ctx.beginPath();
  ctx.ellipse(annotation.x + annotation.width / 2, annotation.y + annotation.height / 2, rx, ry, 0, 0, Math.PI * 2);
  ctx.stroke();
}

// 文字锚点是基线（与 canvas fillText 一致）
export const DEFAULT_FONT_SIZE = 16;

export const FONT_STACKS: Record<FontFamily, string> = {
  sans: '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Microsoft YaHei", "PingFang SC", sans-serif',
  serif: 'Georgia, "Times New Roman", "Songti SC", SimSun, serif',
  mono: '"SF Mono", Consolas, "Courier New", monospace',
};

/// 标注实际使用的 CSS font 简写（内联编辑器与 canvas 共用）
export function textFontOf(a: Pick<Annotation, 'fontSize' | 'fontFamily' | 'bold' | 'italic'>): string {
  const style = a.italic ? 'italic ' : '';
  const weight = a.bold ? 'bold ' : '';
  return `${style}${weight}${a.fontSize ?? DEFAULT_FONT_SIZE}px ${FONT_STACKS[a.fontFamily ?? 'sans']}`;
}

export function textLineHeightOf(a: Pick<Annotation, 'fontSize'>): number {
  return Math.round((a.fontSize ?? DEFAULT_FONT_SIZE) * 1.25);
}

// 量宽用的离屏 ctx：文字标注的命中框按真实字形宽度算，中文不再按 9px/字 低估
let measureCtx: CanvasRenderingContext2D | null = null;
function measureLine(font: string, line: string): number {
  if (!measureCtx) measureCtx = document.createElement('canvas').getContext('2d');
  if (!measureCtx) return line.length * 9;
  measureCtx.font = font;
  return measureCtx.measureText(line).width;
}

function drawText(ctx: CanvasRenderingContext2D, annotation: Annotation) {
  if (!annotation.text) return;
  ctx.font = textFontOf(annotation);
  ctx.textBaseline = 'alphabetic';
  const lineHeight = textLineHeightOf(annotation);
  annotation.text.split('\n').forEach((line, i) => {
    ctx.fillText(line, annotation.x, annotation.y + i * lineHeight);
  });
}

// 马赛克 / 模糊共用：按块取背景图块中心像素填色。
// 之前马赛克用当前标注色涂色块、模糊对空白标注层做 getImageData —— 都不采样画面，
// 用户看到的是一块纯色。统一改为从 source（背景截图）采样。
function drawPixelated(
  ctx: CanvasRenderingContext2D,
  annotation: Annotation,
  source: HTMLImageElement | undefined,
  blockCss: number,
) {
  if (annotation.width === undefined || annotation.height === undefined) return;
  const x = Math.min(annotation.x, annotation.x + annotation.width);
  const y = Math.min(annotation.y, annotation.y + annotation.height);
  const w = Math.abs(annotation.width);
  const h = Math.abs(annotation.height);
  if (w < 1 || h < 1) return;

  const src = source ? getPixelSource(source) : null;
  const scale = src && src.data.width > 0 && source!.clientWidth > 0
    ? src.data.width / source!.clientWidth
    : 1;

  ctx.save();
  ctx.globalAlpha = 1;
  for (let by = 0; by < h; by += blockCss) {
    for (let bx = 0; bx < w; bx += blockCss) {
      if (src) {
        const sx = Math.min(src.data.width - 1, Math.max(0, Math.round((x + bx + blockCss / 2) * scale)));
        const sy = Math.min(src.data.height - 1, Math.max(0, Math.round((y + by + blockCss / 2) * scale)));
        const i = (sy * src.data.width + sx) * 4;
        ctx.fillStyle = `rgb(${src.data.data[i]},${src.data.data[i + 1]},${src.data.data[i + 2]})`;
      } else {
        ctx.fillStyle = annotation.color;
      }
      ctx.fillRect(x + bx, y + by, Math.min(blockCss, w - bx), Math.min(blockCss, h - by));
    }
  }
  ctx.restore();
}

// 荧光笔
function drawHighlighter(ctx: CanvasRenderingContext2D, annotation: Annotation) {
  if (!annotation.points || annotation.points.length < 2) return;
  ctx.save();
  // 荧光笔默认是 3 档线宽对应的 20px；调粗细时按比例跟随（6–60）
  ctx.lineWidth = Math.max(6, Math.min(60, Math.round(20 * (annotation.strokeWidth || 3) / 3)));
  ctx.beginPath();
  ctx.moveTo(annotation.points[0].x, annotation.points[0].y);
  for (let i = 1; i < annotation.points.length; i++) {
    ctx.lineTo(annotation.points[i].x, annotation.points[i].y);
  }
  ctx.stroke();
  ctx.restore();
}

// 检查点是否在标注内（从后向前，后绘制的在上面）
export function hitTestAnnotation(annotations: Annotation[], x: number, y: number): Annotation | null {
  for (let i = annotations.length - 1; i >= 0; i--) {
    const a = annotations[i];
    const padding = 5;
    if (a.width !== undefined && a.height !== undefined) {
      const minX = Math.min(a.x, a.x + a.width) - padding;
      const maxX = Math.max(a.x, a.x + a.width) + padding;
      const minY = Math.min(a.y, a.y + a.height) - padding;
      const maxY = Math.max(a.y, a.y + a.height) + padding;
      if (x >= minX && x <= maxX && y >= minY && y <= maxY) return a;
    } else if (a.endX !== undefined && a.endY !== undefined) {
      const minX = Math.min(a.x, a.endX) - padding;
      const maxX = Math.max(a.x, a.endX) + padding;
      const minY = Math.min(a.y, a.endY) - padding;
      const maxY = Math.max(a.y, a.endY) + padding;
      if (x >= minX && x <= maxX && y >= minY && y <= maxY) return a;
    } else if (a.type === 'text') {
      const lines = (a.text ?? '').split('\n');
      const font = textFontOf(a);
      const textWidth = Math.max(5, ...lines.map((l) => measureLine(font, l)));
      const textHeight = lines.length * textLineHeightOf(a);
      if (x >= a.x - padding && x <= a.x + textWidth + padding &&
          y >= a.y - textHeight - padding && y <= a.y + padding) return a;
    } else if (a.points && a.points.length > 0) {
      for (const p of a.points) {
        if (Math.abs(x - p.x) < padding + 5 && Math.abs(y - p.y) < padding + 5) return a;
      }
    }
  }
  return null;
}

// 获取调整手柄位置
export function getResizeHandles(annotation: Annotation): { id: string; x: number; y: number }[] {
  if (annotation.width === undefined || annotation.height === undefined) return [];
  const x = annotation.x;
  const y = annotation.y;
  const w = annotation.width;
  const h = annotation.height;
  return [
    { id: 'nw', x, y },
    { id: 'ne', x: x + w, y },
    { id: 'sw', x, y: y + h },
    { id: 'se', x: x + w, y: y + h },
  ];
}

