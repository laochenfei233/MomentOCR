import { useState, useCallback, useEffect, useLayoutEffect, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { listen } from '@tauri-apps/api/event';
import { useSnipasteStore, type Annotation, type AnnotationType, type Point, type PinData, type FontFamily } from '../stores/snipasteStore';
import { drawAnnotation } from '../lib/annotations';
import { pickColorFromImage, drawLoupe } from '../lib/colorPicker';
import InlineText from '../components/InlineText';
import StylePanel from '../components/StylePanel';
import {
  IconPen, IconHighlighter, IconText, IconArrow, IconRect, IconEllipse,
  IconThrough, IconPipette, IconX, IconCopy, IconSave, IconCheck, IconStyle,
} from '../lib/icons';

/// @tauri-apps/api 的 window 模块没有导出这个类型，按 API 文档的取值本地声明
type ResizeDirection = 'East' | 'North' | 'NorthEast' | 'NorthWest' | 'South' | 'SouthEast' | 'SouthWest' | 'West';

const PIN_TOOLS: AnnotationType[] = ['pen', 'arrow', 'rectangle', 'ellipse', 'text', 'highlighter'];
const COLORS = ['#FF3B30', '#FF9500', '#FFCC00', '#34C759', '#007AFF', '#5856D6', '#AF52DE', '#000000', '#FFFFFF'];
const OPACITIES = [1, 0.8, 0.6, 0.4];

/// 八向缩放手柄：命中区 + 系统级 resize 拖动方向
const RESIZE_ZONES: { id: string; dir: ResizeDirection; style: React.CSSProperties }[] = [
  { id: 'n', dir: 'North', style: { top: 0, left: 10, right: 10, height: 6, cursor: 'ns-resize' } },
  { id: 's', dir: 'South', style: { bottom: 0, left: 10, right: 10, height: 6, cursor: 'ns-resize' } },
  { id: 'w', dir: 'West', style: { left: 0, top: 10, bottom: 10, width: 6, cursor: 'ew-resize' } },
  { id: 'e', dir: 'East', style: { right: 0, top: 10, bottom: 10, width: 6, cursor: 'ew-resize' } },
  { id: 'nw', dir: 'NorthWest', style: { left: 0, top: 0, width: 12, height: 12, cursor: 'nwse-resize' } },
  { id: 'ne', dir: 'NorthEast', style: { right: 0, top: 0, width: 12, height: 12, cursor: 'nesw-resize' } },
  { id: 'sw', dir: 'SouthWest', style: { left: 0, bottom: 0, width: 12, height: 12, cursor: 'nesw-resize' } },
  { id: 'se', dir: 'SouthEast', style: { right: 0, bottom: 0, width: 12, height: 12, cursor: 'nwse-resize' } },
];

const MENU_W = 208;

export default function PinWindow() {
  const [pin, setPin] = useState<PinData | null>(null);
  // 未旋转时的图片物理尺寸：窗口尺寸 = 旋转奇偶决定是否交换
  const [content, setContent] = useState({ w: 0, h: 0 });
  const [opacity, setOpacity] = useState(1);
  const [quarterTurns, setQuarterTurns] = useState(0);
  const [flipH, setFlipH] = useState(false);
  const [flipV, setFlipV] = useState(false);
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [showStylePanel, setShowStylePanel] = useState(false);
  // 菜单比贴图大时窗口会被临时撑开；记录 (扩容宽, 扩容高)（CSS），
  // 图片按一半补偿保持原位，content 尺寸不动，导出也不会被撑大的窗口污染
  const [expansion, setExpansion] = useState({ dw: 0, dh: 0 });
  const [topmost, setTopmost] = useState(true);
  const [through, setThrough] = useState(false);
  const [annotating, setAnnotating] = useState(false);
  const [picking, setPicking] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [editing, setEditing] = useState<{
    x: number; y: number; id?: string; value: string;
    fontSize?: number; fontFamily?: FontFamily; bold?: boolean; italic?: boolean;
  } | null>(null);

  // 贴图本地标注（与 overlay 的全局 store 独立）
  const [annotations, setAnnotations] = useState<Annotation[]>([]);
  const [isDrawing, setIsDrawing] = useState(false);
  const [draft, setDraft] = useState<Annotation | null>(null);
  const {
    activeTool, setActiveTool, annotationColor, setAnnotationColor,
    strokeWidth, fontSize, fontFamily, bold, italic,
  } = useSnipasteStore();

  // getCurrentWindow() 每次调用返回新对象：直接放渲染体再进 effect 依赖，
  // 会变成「每次渲染重跑 effect → setState → 再渲染」的无限循环（实测 ~900 次/秒）
  const win = useRef(getCurrentWindow()).current;
  const winLabel = win.label;
  const rootRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const imgRef = useRef<HTMLImageElement>(null);
  const annotatingRef = useRef(false);
  const pickingRef = useRef(false);
  const turnsRef = useRef(0);
  const expandedRef = useRef<{ w: number; h: number; content: { w: number; h: number } } | null>(null);
  const expansionRef = useRef({ dw: 0, dh: 0 });
  // 菜单缩回窗口时 resize 事件会把 content 改成窗口尺寸（小贴图被系统最小宽度撑过，
  // 两者并不相等）。记下「缩回后应得的 content」，只忽略那一次回调；
  // 若用户在这期间自己拖边缘（尺寸对不上），照常更新 content。
  const restoreExpectRef = useRef<{ w: number; h: number } | null>(null);
  annotatingRef.current = annotating;
  pickingRef.current = picking;
  turnsRef.current = quarterTurns;

  const dpr = window.devicePixelRatio || 1;

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 1800);
  }, []);

  // 透明窗口：贴图降低不透明度时要透出桌面，而不是窗口底色
  useEffect(() => {
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';
  }, []);

  // 按 label 取回贴图数据（Rust 侧 PIN_IMAGES）
  useEffect(() => {
    void invoke<PinData>('snipaste_get_pin_image', { label: winLabel })
      .then((data) => {
        setPin(data);
        setContent({ w: Math.round(data.width), h: Math.round(data.height) });
      })
      .catch((err) => console.error('Failed to load pin data:', err));
  }, [winLabel]);

  // 窗口尺寸跟随（拖边缘缩放、滚轮缩放、旋转后都是系统/命令改窗口，这里统一回读）
  useEffect(() => {
    let un: (() => void) | undefined;
    void win.onResized(({ payload }) => {
      // 菜单撑开的临时尺寸不是用户意图，不能拿它改 content（否则图片会被拉伸、
      // 复制/另存为会导出撑大后的图）
      if (expansionRef.current.dw !== 0 || expansionRef.current.dh !== 0) return;
      const odd = turnsRef.current % 2 === 1;
      const next = odd
        ? { w: payload.height, h: payload.width }
        : { w: payload.width, h: payload.height };
      const expect = restoreExpectRef.current;
      if (expect) {
        restoreExpectRef.current = null;
        if (Math.abs(next.w - expect.w) <= 1 && Math.abs(next.h - expect.h) <= 1) return;
      }
      // 尺寸没变就别 setState：resize 事件在拖拽/DPI 变化时会连发
      setContent((prev) => (prev.w === next.w && prev.h === next.h ? prev : next));
    }).then((f) => { un = f; }).catch(() => {});
    return () => { un?.(); };
  }, [win]);

  // 全局 Alt+P 解除穿透时同步徽标
  useEffect(() => {
    const p = listen('pin-through-released', () => setThrough(false));
    return () => { p.then((f) => f()).catch(() => {}); };
  }, []);

  // 归位视图变换：标注/取色在未旋转坐标系里工作，进入前把旋转/镜像还原。
  // 缩放尺寸保留（用户滚轮调过的贴图大小不该因为标注被打回原形）。
  const resetTransform = useCallback(async () => {
    const wasOdd = quarterTurns % 2 === 1;
    turnsRef.current = 0;
    setQuarterTurns(0);
    setFlipH(false);
    setFlipV(false);
    if (wasOdd) {
      try {
        await invoke('snipaste_pin_resize', { width: Math.round(content.w), height: Math.round(content.h) });
      } catch (err) {
        console.error('reset size failed:', err);
      }
    }
  }, [quarterTurns, content]);

  // 旋转：奇数次 90° 交换窗口物理尺寸
  const rotate = useCallback(async (dir: 1 | -1) => {
    const next = (quarterTurns + (dir === 1 ? 1 : 3)) % 4;
    turnsRef.current = next;
    setQuarterTurns(next);
    const w = next % 2 === 1 ? content.h : content.w;
    const h = next % 2 === 1 ? content.w : content.h;
    try {
      await invoke('snipaste_pin_resize', { width: Math.round(w), height: Math.round(h) });
    } catch (err) {
      console.error('rotate resize failed:', err);
    }
  }, [quarterTurns, content]);

  // 滚轮缩放：改窗口尺寸并保持中心不动（Snipaste 是整张贴图缩放，不缩画布内容）
  const zoom = useCallback(async (factor: number) => {
    // 系统有最小窗口尺寸（约 120 逻辑宽），比它更小的请求会被 Windows 直接抬到下限。
    // 已经缩到下限时直接不动，免得用户继续缩、图片反而被抬大。
    const minW = Math.round(120 * dpr);
    const minH = Math.round(40 * dpr);
    const targetW = Math.round(content.w * factor);
    const targetH = Math.round(content.h * factor);
    if (factor < 1 && (targetW < minW || targetH < minH)) return;
    const w = Math.max(minW, Math.min(8000, targetW));
    const h = Math.max(minH, Math.min(8000, targetH));
    try {
      await invoke('snipaste_pin_resize_centered', { width: w, height: h });
    } catch (err) {
      console.error('zoom failed:', err);
    }
  }, [content, dpr]);

  // ---- 右键菜单 ----
  // HTML 浮层不能超出窗口：装不下时临时撑开，关闭后恢复。撑开期间 content 不变、
  // 图片按一半位移补偿，视觉上贴图原地不动。
  const expandWindowFor = useCallback(async (needW: number, needH: number) => {
    const innerW = window.innerWidth;
    const innerH = window.innerHeight;
    const dw = Math.max(0, needW - innerW);
    const dh = Math.max(0, needH - innerH);
    if (dw > 0 || dh > 0) {
      expandedRef.current = {
        w: Math.round(innerW * dpr),
        h: Math.round(innerH * dpr),
        content: { ...content },
      };
      expansionRef.current = { dw, dh };
      setExpansion({ dw, dh });
      await invoke('snipaste_pin_resize', {
        width: Math.round((innerW + dw) * dpr),
        height: Math.round((innerH + dh) * dpr),
      }).catch(() => {});
    }
    return { innerW, innerH, dw, dh };
  }, [dpr, content]);

  const openMenu = useCallback(async (x: number, y: number) => {
    const needW = MENU_W + 12;
    const needH = 300;
    const { innerW, innerH, dw, dh } = await expandWindowFor(needW, needH);
    const targetW = innerW + dw;
    const targetH = innerH + dh;
    setMenu({
      x: Math.max(6, Math.min(x, targetW - MENU_W - 6)),
      y: Math.max(6, Math.min(y, targetH - needH)),
    });
  }, [expandWindowFor]);

  const closeMenuAndRestore = useCallback(async () => {
    setMenu(null);
    const prev = expandedRef.current;
    expandedRef.current = null;
    expansionRef.current = { dw: 0, dh: 0 };
    setExpansion({ dw: 0, dh: 0 });
    if (prev) {
      restoreExpectRef.current = prev.content;
      // 兜底：万一系统没发 resize 事件，别让这个标记一直吞掉后续回调
      setTimeout(() => { restoreExpectRef.current = null; }, 1200);
      setContent(prev.content);
      await invoke('snipaste_pin_resize', { width: prev.w, height: prev.h }).catch(() => {});
    }
  }, []);

  // 导出当前画面（旋转/翻转/透明度 + 本地标注），复制与另存为共用
  const composeImage = useCallback(async (): Promise<string | null> => {
    const img = imgRef.current;
    if (!img || content.w === 0 || content.h === 0) return null;
    const odd = quarterTurns % 2 === 1;
    const w = odd ? content.h : content.w;
    const h = odd ? content.w : content.h;
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext('2d');
    if (!ctx) return null;
    ctx.translate(w / 2, h / 2);
    ctx.rotate((quarterTurns * Math.PI) / 2);
    ctx.scale(flipH ? -1 : 1, flipV ? -1 : 1);
    ctx.globalAlpha = opacity;
    ctx.drawImage(img, -content.w / 2, -content.h / 2, content.w, content.h);
    ctx.globalAlpha = 1;
    // 标注是在未旋转的 CSS 坐标系里画的：回到内容原点再按 dpr 放大
    ctx.translate(-content.w / 2, -content.h / 2);
    ctx.scale(dpr, dpr);
    for (const a of annotations) drawAnnotation(ctx, a, img);
    return canvas.toDataURL('image/png').split(',')[1];
  }, [content, quarterTurns, flipH, flipV, opacity, annotations, dpr]);

  // 退出标注/取色：先把标注烘进图片，再退出。这样之后的旋转/缩放/复制
  // 都只面对一张成品图，不会再出现「标注没跟着图转」的坐标系问题。
  const exitModes = useCallback(() => {
    if (showStylePanel) {
      setShowStylePanel(false);
      void closeMenuAndRestore();
    }
    if (annotations.length > 0) {
      void composeImage().then((b64) => {
        if (b64) {
          setPin((p) => (p ? { ...p, image_data: b64 } : p));
          setAnnotations([]);
        }
      });
    }
    setAnnotating(false);
    setPicking(false);
    setDraft(null);
    setIsDrawing(false);
    setEditing(null);
  }, [annotations, composeImage, showStylePanel, closeMenuAndRestore]);

  const copyImage = useCallback(async () => {
    const b64 = await composeImage();
    if (!b64) return;
    const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    try {
      await invoke('snipaste_copy_to_clipboard', { data: Array.from(bytes) });
      showToast('已复制到剪贴板');
    } catch (err) {
      showToast(`复制失败：${err}`);
    }
  }, [composeImage, showToast]);

  const saveImage = useCallback(async () => {
    const b64 = await composeImage();
    if (!b64) return;
    const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
    try {
      const path = await invoke<string>('snipaste_save_screenshot', { data: Array.from(bytes) });
      showToast(`已保存到 ${path}`);
    } catch (err) {
      showToast(`保存失败：${err}`);
    }
  }, [composeImage, showToast]);

  const toggleStylePanel = useCallback(async () => {
    if (showStylePanel) {
      setShowStylePanel(false);
      await closeMenuAndRestore();
      return;
    }
    await expandWindowFor(264, 270);
    setShowStylePanel(true);
  }, [showStylePanel, expandWindowFor, closeMenuAndRestore]);

  const toggleTopmost = useCallback(async () => {
    const next = !topmost;
    try {
      await invoke('snipaste_pin_set_always_on_top', { enabled: next });
      setTopmost(next);
    } catch (err) {
      showToast(`置顶切换失败：${err}`);
    }
  }, [topmost, showToast]);

  const enableThrough = useCallback(async () => {
    try {
      await invoke('snipaste_toggle_mouse_through', { label: win.label, enable: true });
      setThrough(true);
      showToast('已开启鼠标穿透 · Alt+P 恢复');
    } catch (err) {
      console.error('mouse-through failed:', err);
    }
  }, [win, showToast]);

  // 键盘：ESC 退出模式或关闭；1/2 旋转、3/4 镜像、空格标注
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (editing) return;
      if (e.key === 'Escape') {
        if (menu) { void closeMenuAndRestore(); return; }
        if (annotating || picking || activeTool) {
          exitModes();
          setActiveTool(null);
        } else {
          invoke('snipaste_pin_close').catch(() => {});
        }
        return;
      }
      if (e.altKey) return; // Alt 组合键交给全局 Alt+P，窗口内不响应
      if (annotating && e.key === ' ') {
        e.preventDefault();
        exitModes();
        return;
      }
      if (annotating || picking) return;
      if (e.key === '1') rotate(-1);
      else if (e.key === '2') rotate(1);
      else if (e.key === '3') setFlipH((v) => !v);
      else if (e.key === '4') setFlipV((v) => !v);
      else if (e.key === ' ') {
        e.preventDefault();
        setMenu(null);
        setActiveTool(null);
        void resetTransform().then(() => setAnnotating(true));
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [annotating, picking, activeTool, exitModes, setActiveTool, rotate, resetTransform, menu, closeMenuAndRestore, editing]);

  // 滚轮：普通=缩放贴图，Ctrl=透明度（原生非 passive 监听以便 preventDefault）
  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      if (annotatingRef.current || pickingRef.current || menu) return;
      const delta = e.deltaY > 0 ? -0.1 : 0.1;
      if (e.ctrlKey) {
        setOpacity((o) => Math.max(0.1, Math.min(1, +(o + delta).toFixed(2))));
      } else {
        void zoom(e.deltaY > 0 ? 0.92 : 1.08);
      }
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [zoom, menu]);

  // 左键按住 → 原生拖拽（标注/取色/菜单下不拖拽）。
  // startDragging 的原生循环会吞掉后续鼠标事件，浏览器的 dblclick 永远不会触发，
  // 所以双击关闭用自计时（400ms 内第二次按下）实现，且该次按下不再启动拖拽。
  const lastPressRef = useRef(0);
  const handleMouseDown = useCallback((e: React.MouseEvent) => {
    if (e.button !== 0 || annotating || picking) return;
    if (menu) { void closeMenuAndRestore(); return; }
    const now = Date.now();
    if (now - lastPressRef.current < 400) {
      lastPressRef.current = 0;
      invoke('snipaste_pin_close').catch((err) => console.error('close failed:', err));
      return;
    }
    lastPressRef.current = now;
    invoke('snipaste_pin_start_drag').catch((err) => console.error('startDragging failed:', err));
  }, [annotating, picking, menu, closeMenuAndRestore]);

  const handleContextMenu = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    if (annotating || picking) {
      exitModes();
      setActiveTool(null);
      return;
    }
    void openMenu(e.clientX, e.clientY);
  }, [annotating, picking, openMenu, exitModes, setActiveTool]);

  // ---- 贴图内标注绘制 ----
  const redrawPinCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, canvas.clientWidth, canvas.clientHeight);
    const source = imgRef.current ?? undefined;
    for (const a of annotations) drawAnnotation(ctx, a, source);
    if (draft) drawAnnotation(ctx, draft, source);
  }, [annotations, draft, dpr]);

  // 画布尺寸只在进入标注模式时设一次：每次 mousemove 重设 canvas.width 会重新分配整张位图，
  // 大贴图上画笔会明显发滞。标注期间窗口尺寸固定（进入前已 resetTransform）。
  useLayoutEffect(() => {
    if (!annotating) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    canvas.width = canvas.clientWidth * dpr;
    canvas.height = canvas.clientHeight * dpr;
  }, [annotating, dpr]);

  // 取色层同理：只在进入取色时分配一次
  useLayoutEffect(() => {
    if (!picking) return;
    const canvas = canvasRef.current;
    if (!canvas) return;
    canvas.width = canvas.clientWidth * dpr;
    canvas.height = canvas.clientHeight * dpr;
  }, [picking, dpr]);

  useEffect(() => {
    if (annotating) redrawPinCanvas();
  }, [annotating, redrawPinCanvas]);

  const canvasPos = (e: React.MouseEvent): Point => ({ x: e.clientX, y: e.clientY });

  const handleAnnotateDown = useCallback((e: React.MouseEvent) => {
    if (!annotating || !activeTool || e.button !== 0) return;
    if (showStylePanel) {
      // 点画布即收起样式面板并还原临时撑开的窗口
      setShowStylePanel(false);
      void closeMenuAndRestore();
      return;
    }
    const p = canvasPos(e);
    const base: Annotation = {
      id: `pin-${Date.now()}`,
      type: activeTool,
      x: p.x,
      y: p.y,
      color: annotationColor,
      strokeWidth,
    };
    if (activeTool === 'text') {
      // 同 overlay：阻止 mousedown 默认取焦把刚挂载的 textarea 立刻 blur 掉
      e.preventDefault();
      setEditing({ x: p.x, y: p.y, value: '' });
      return;
    }
    if (activeTool === 'pen' || activeTool === 'highlighter') base.points = [p];
    setIsDrawing(true);
    setDraft(base);
  }, [annotating, activeTool, annotationColor, strokeWidth, showStylePanel, closeMenuAndRestore]);

  const handleAnnotateMove = useCallback((e: React.MouseEvent) => {
    if (!isDrawing || !draft) return;
    const p = canvasPos(e);
    if (draft.type === 'pen' || draft.type === 'highlighter') {
      setDraft({ ...draft, points: [...(draft.points ?? []), p] });
    } else {
      setDraft({ ...draft, endX: p.x, endY: p.y, width: p.x - draft.x, height: p.y - draft.y });
    }
  }, [isDrawing, draft]);

  const handleAnnotateUp = useCallback(() => {
    if (!isDrawing || !draft) return;
    setAnnotations((prev) => [...prev, draft]);
    setDraft(null);
    setIsDrawing(false);
  }, [isDrawing, draft]);

  // ---- 取色（右键菜单进入，单击复制 HEX）----
  // 不绑定单独的 Alt：全局 Alt+P（解除穿透）会先送来一次 Alt keydown，
  // 任何基于 Alt 按下的切换都会把贴图误切进取色模式、直接导致拖不动。
  const handlePickMove = useCallback((e: React.MouseEvent) => {
    if (!picking) return;
    const canvas = canvasRef.current;
    const img = imgRef.current;
    if (!canvas || !img) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, canvas.clientWidth, canvas.clientHeight);
    drawLoupe(ctx, img, e.clientX, e.clientY, { dpr, cssW: canvas.clientWidth, cssH: canvas.clientHeight });
  }, [picking, dpr]);

  const handlePickClick = useCallback(async (e: React.MouseEvent) => {
    if (!picking) return;
    const img = imgRef.current;
    if (!img) return;
    const info = pickColorFromImage(img, e.clientX, e.clientY, dpr);
    if (info) {
      try {
        await navigator.clipboard.writeText(info.hex);
        showToast(`已复制 ${info.hex}`);
      } catch {
        showToast(info.hex);
      }
    }
  }, [picking, dpr, showToast]);

  const commitEditing = useCallback((text: string) => {
    if (!editing) return;
    if (text) {
      if (editing.id) {
        setAnnotations((prev) => prev.map((a) => (a.id === editing.id ? { ...a, text } : a)));
      } else {
        setAnnotations((prev) => [...prev, {
          id: `pin-${Date.now()}`,
          type: 'text',
          x: editing.x,
          y: editing.y,
          color: annotationColor,
          strokeWidth,
          fontSize,
          fontFamily,
          bold,
          italic,
          text,
        }]);
      }
    }
    setEditing(null);
  }, [editing, annotationColor, strokeWidth, fontSize, fontFamily, bold, italic]);

  if (!pin) {
    return <div style={{ width: '100%', height: '100%', background: 'transparent' }} />;
  }

  const imgW = content.w / dpr;
  const imgH = content.h / dpr;

  const toolIcon: Partial<Record<AnnotationType, React.ReactNode>> = {
    pen: <IconPen size={15} />, arrow: <IconArrow size={15} />, rectangle: <IconRect size={15} />,
    ellipse: <IconEllipse size={15} />,
    text: <IconText size={15} />, highlighter: <IconHighlighter size={15} />,
  };

  return (
    <div
      ref={rootRef}
      className="sn-pin-root"
      style={{
        position: 'fixed',
        inset: 0,
        background: 'transparent',
        cursor: annotating ? 'crosshair' : picking ? 'none' : menu ? 'default' : 'grab',
        userSelect: 'none',
        overflow: 'hidden',
      }}
      onMouseDown={handleMouseDown}
      onContextMenu={handleContextMenu}
    >
      {/* 图片本体 + 发丝描边（旋转/翻转/透明度都作用在这一层） */}
      <div
        style={{
          position: 'absolute',
          left: '50%',
          top: '50%',
          width: imgW,
          height: imgH,
          transform: `translate(-50%, -50%) translate(${-expansion.dw / 2}px, ${-expansion.dh / 2}px) rotate(${quarterTurns * 90}deg) scaleX(${flipH ? -1 : 1}) scaleY(${flipV ? -1 : 1})`,
          transformOrigin: 'center',
          opacity,
          pointerEvents: 'none',
        }}
      >
        <img
          ref={imgRef}
          src={`data:image/png;base64,${pin.image_data}`}
          style={{ width: '100%', height: '100%', display: 'block' }}
          draggable={false}
        />
        <div style={{ position: 'absolute', inset: 0, boxShadow: 'inset 0 0 0 1px rgba(0,0,0,0.16)', borderRadius: 1 }} />
      </div>

      {/* 标注 / 取色画布层 */}
      {(annotating || picking) && (
        <canvas
          ref={canvasRef}
          style={{ position: 'absolute', inset: 0, width: '100%', height: '100%' }}
          onMouseDown={annotating ? handleAnnotateDown : undefined}
          onMouseMove={annotating ? handleAnnotateMove : handlePickMove}
          onMouseUp={annotating ? handleAnnotateUp : undefined}
          onClick={picking ? handlePickClick : undefined}
        />
      )}

      {/* 内联文字 */}
      {editing && (
        <InlineText
          x={editing.x}
          y={editing.y}
          color={annotationColor}
          fontSize={editing.fontSize ?? fontSize}
          fontFamily={editing.fontFamily ?? fontFamily}
          bold={editing.bold ?? bold}
          italic={editing.italic ?? italic}
          initial={editing.value}
          onCommit={commitEditing}
          onCancel={() => setEditing(null)}
        />
      )}

      {/* 标注工具条 */}
      {annotating && !editing && (
        <div
          className="sn-glass sn-bar"
          style={{ position: 'absolute', top: 6, left: 6, right: 6, flexWrap: 'wrap' }}
          onMouseDown={(e) => e.stopPropagation()}
          onContextMenu={(e) => e.stopPropagation()}
        >
          {PIN_TOOLS.map((t) => (
            <button
              key={t}
              className="sn-btn"
              data-active={activeTool === t}
              title={t}
              onClick={() => setActiveTool(activeTool === t ? null : t)}
            >
              {toolIcon[t]}
            </button>
          ))}
          <div className="sn-div" />
          <div style={{ display: 'flex', alignItems: 'center', gap: 3 }}>
            {COLORS.slice(0, 7).map((c) => (
              <button
                key={c}
                className="sn-swatch"
                style={{ width: 16, height: 16, borderWidth: 1, background: c, boxShadow: annotationColor === c ? '0 0 0 2px #007AFF' : '0 0 0 1px rgba(0,0,0,.15)' }}
                onClick={() => setAnnotationColor(c)}
              />
            ))}
          </div>
          <button
            className="sn-btn"
            data-active={showStylePanel}
            title="线宽与字体样式"
            onClick={() => { void toggleStylePanel(); }}
          >
            <IconStyle size={15} />
          </button>
          {showStylePanel && (
            <StylePanel style={{ left: 6, top: 'calc(100% + 8px)' }} />
          )}
          <button
            className="sn-primary"
            style={{ marginLeft: 'auto', height: 26, padding: '0 10px' }}
            onClick={() => { exitModes(); setActiveTool(null); }}
          >
            <IconCheck size={13} /> 完成
          </button>
        </div>
      )}

      {/* 八向缩放命中区（不遮挡中间拖动区） */}
      {!annotating && !picking && !menu && RESIZE_ZONES.map((z) => (
        <div
          key={z.id}
          style={{ position: 'absolute', ...z.style, zIndex: 5 }}
          onMouseDown={(e) => {
            if (e.button !== 0) return;
            e.stopPropagation();
            void win.startResizeDragging(z.dir).catch((err) => console.error('resize failed:', err));
          }}
          onContextMenu={(e) => e.stopPropagation()}
        />
      ))}

      {/* 右键菜单 */}
      {menu && (
        <div
          className="sn-glass sn-menu"
          style={{ left: menu.x, top: menu.y, minWidth: MENU_W }}
          onMouseDown={(e) => e.stopPropagation()}
          onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); }}
        >
          <button className="sn-menu-item" onClick={() => { void closeMenuAndRestore(); void copyImage(); }}>
            <IconCopy size={14} /> 复制图片
          </button>
          <button className="sn-menu-item" onClick={() => { void closeMenuAndRestore(); void saveImage(); }}>
            <IconSave size={14} /> 保存到桌面
          </button>
          <div className="sn-menu-sep" />
          <button className="sn-menu-item" data-checked={topmost} onClick={() => { void toggleTopmost(); }}>
            <span className="sn-menu-check">{topmost && <IconCheck size={13} />}</span> 始终置顶
          </button>
          <div className="sn-menu-item" style={{ cursor: 'default' }}>
            不透明度
            <div style={{ marginLeft: 'auto', display: 'flex', gap: 2 }}>
              {OPACITIES.map((v) => (
                <button
                  key={v}
                  className="sn-btn"
                  style={{ width: 26, height: 22, fontSize: 10.5, background: opacity === v ? 'rgba(0,122,255,.12)' : undefined, color: opacity === v ? '#007AFF' : '#6E6E73' }}
                  onClick={() => setOpacity(v)}
                >
                  {Math.round(v * 100)}
                </button>
              ))}
            </div>
          </div>
          <div className="sn-menu-sep" />
          <button className="sn-menu-item" onClick={() => { void closeMenuAndRestore(); setActiveTool(null); void resetTransform().then(() => setAnnotating(true)); }}>
            <IconPen size={14} /> 标注<span className="sn-menu-hint">空格</span>
          </button>
          <button className="sn-menu-item" onClick={() => { void closeMenuAndRestore(); void resetTransform().then(() => setPicking(true)); }}>
            <IconPipette size={14} /> 取色
          </button>
          <button className="sn-menu-item" onClick={() => { void closeMenuAndRestore(); void enableThrough(); }}>
            <IconThrough size={14} /> 鼠标穿透<span className="sn-menu-hint">Alt+P 恢复</span>
          </button>
          <div className="sn-menu-sep" />
          <button className="sn-menu-item" onClick={() => { void closeMenuAndRestore(); void invoke('snipaste_pin_close'); }}>
            <IconX size={14} /> 关闭
          </button>
        </div>
      )}

      {/* 取色模式提示 */}
      {picking && !through && (
        <div className="sn-badge" style={{ top: 8, left: 8 }}>
          取色模式 · 单击复制 HEX · Esc 退出
        </div>
      )}

      {/* 穿透徽标：窗口收不到输入了，只剩这块提示怎么恢复 */}
      {through && (
        <div className="sn-badge" style={{ top: 8, left: 8 }}>
          穿透中 · Alt+P 恢复
        </div>
      )}

      {/* 轻提示 */}
      {toast && (
        <div className="sn-badge" style={{ bottom: 10, left: '50%', transform: 'translateX(-50%)', maxWidth: '80vw', overflow: 'hidden', textOverflow: 'ellipsis' }}>
          {toast}
        </div>
      )}
    </div>
  );
}
