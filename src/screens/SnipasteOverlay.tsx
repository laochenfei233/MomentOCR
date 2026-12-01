import { useState, useCallback, useEffect, useRef, useLayoutEffect, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { emit, listen } from '@tauri-apps/api/event';
import { useSnipasteStore, type Point, type Annotation, type AnnotationType, type FontFamily } from '../stores/snipasteStore';
import { drawAnnotation, hitTestAnnotation, getResizeHandles } from '../lib/annotations';
import { pickColorFromImage, drawMagnifier, drawLoupe } from '../lib/colorPicker';
import InlineText from '../components/InlineText';
import StylePanel from '../components/StylePanel';
import {
  IconPen, IconLine, IconArrow, IconRect, IconEllipse, IconHighlighter, IconText, IconMosaic, IconBlur,
  IconSave, IconCopy, IconPin, IconScanText, IconX, IconUndo, IconRedo, IconStyle,
} from '../lib/icons';

interface Selection {
  startX: number;
  startY: number;
  endX: number;
  endY: number;
}

/// Rust snipaste::SelectionState（全局物理坐标）。选区是会话级共享状态：
/// Rust 为唯一事实源，所有 overlay 窗口渲染同一份广播。
interface GlobalSelection {
  dragging: boolean;
  start: [number, number] | null;
  current: [number, number];
}

interface GhostRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/// Rust snipaste::DetectRect（物理坐标）
interface DetectRectRaw {
  x: number;
  y: number;
  width: number;
  height: number;
}

/// Rust snipaste::CropOutput
interface CropOutput {
  path: string;
  base64: string;
}

type SelHandle = 'move' | 'n' | 's' | 'e' | 'w' | 'nw' | 'ne' | 'sw' | 'se';

interface SelDrag {
  mode: SelHandle;
  startX: number;
  startY: number;
  base: { x: number; y: number; w: number; h: number };
}

/// 本窗口所属显示器（Rust 建窗时经 URL 参数写入）：
/// ?mode=instant|toolbar|long&m={index}&mx={物理原点}&my=…&mscale={scale}
function initMonitor() {
  const params = new URLSearchParams(window.location.search);
  return {
    index: params.get('m') ? Number(params.get('m')) : 0,
    x: Number(params.get('mx') ?? 0),
    y: Number(params.get('my') ?? 0),
    scale: Number(params.get('mscale') ?? 0) || 1,
    fromUrl: params.get('mx') !== null,
  };
}

function base64ToBytes(b64: string): Uint8Array {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

const COLORS = ['#FF3B30', '#FF9500', '#FFCC00', '#34C759', '#007AFF', '#5856D6', '#AF52DE', '#000000', '#FFFFFF'];

const TOOL_KEYS: Record<string, AnnotationType> = {
  p: 'pen', l: 'line', a: 'arrow', r: 'rectangle', e: 'ellipse',
  h: 'highlighter', t: 'text', m: 'mosaic', b: 'blur',
};

const TOOL_HINTS: Record<AnnotationType, string> = {
  pen: '按住鼠标拖动绘制',
  line: '按住鼠标拖动绘制直线',
  arrow: '按住鼠标拖动绘制箭头',
  rectangle: '按住鼠标拖动绘制矩形',
  ellipse: '按住鼠标拖动绘制椭圆',
  text: '点击画布添加文字',
  mosaic: '按住鼠标拖动添加马赛克',
  highlighter: '按住鼠标拖动高亮',
  blur: '按住鼠标拖动添加模糊',
};

const HANDLE_HIT = 12;

/// 选区手柄命中（CSS 坐标）。8 个方向 + 拖动区；命中区比视觉手柄大，
/// 避免 1px 级瞄准。角点优先于边中点。
function hitSelectionHandle(x: number, y: number, r: { left: number; top: number; width: number; height: number }): SelHandle | null {
  const right = r.left + r.width;
  const bottom = r.top + r.height;
  const cx = r.left + r.width / 2;
  const cy = r.top + r.height / 2;
  const near = (hx: number, hy: number) => Math.abs(x - hx) <= HANDLE_HIT && Math.abs(y - hy) <= HANDLE_HIT;
  const points: [SelHandle, number, number][] = [
    ['nw', r.left, r.top], ['ne', right, r.top], ['sw', r.left, bottom], ['se', right, bottom],
    ['n', cx, r.top], ['s', cx, bottom], ['w', r.left, cy], ['e', right, cy],
  ];
  for (const [mode, px, py] of points) {
    if (near(px, py)) return mode;
  }
  if (x > r.left && x < right && y > r.top && y < bottom) return 'move';
  return null;
}

export default function SnipasteOverlay() {
  const [imageSrc, setImageSrc] = useState<string>('');
  const [framesReady, setFramesReady] = useState(false);
  const [globalSel, setGlobalSel] = useState<GlobalSelection>({ dragging: false, start: null, current: [0, 0] });
  const [isLongScreenshot, setIsLongScreenshot] = useState(false);
  const [isInstant, setIsInstant] = useState(false);
  const [showColorPicker, setShowColorPicker] = useState(false);
  const [showStylePanel, setShowStylePanel] = useState(false);
  const [picking, setPicking] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [detectRect, setDetectRect] = useState<GhostRect | null>(null);
  const [cursor, setCursor] = useState<Point | null>(null);
  const [selDrag, setSelDrag] = useState<SelDrag | null>(null);
  const [editing, setEditing] = useState<{
    x: number; y: number; id?: string; value: string;
    fontSize?: number; fontFamily?: FontFamily; bold?: boolean; italic?: boolean;
  } | null>(null);
  const [toolbarSize, setToolbarSize] = useState({ w: 0, h: 0 });

  // 绘图状态
  const [isDrawing, setIsDrawing] = useState(false);
  const [currentPoints, setCurrentPoints] = useState<Point[]>([]);
  const [drawStart, setDrawStart] = useState<Point | null>(null);
  const [drawEnd, setDrawEnd] = useState<Point | null>(null);

  // 标注选择/调整状态
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [isResizing, setIsResizing] = useState(false);
  const [resizeHandle, setResizeHandle] = useState<string | null>(null);
  const [resizeStart, setResizeStart] = useState<Point | null>(null);
  const [isMoving, setIsMoving] = useState(false);
  const [moveStart, setMoveStart] = useState<Point | null>(null);

  const {
    activeTool,
    setActiveTool,
    annotations,
    addAnnotation,
    updateAnnotation,
    removeAnnotation,
    undoAnnotation,
    redoAnnotation,
    clearAnnotations,
    undoneAnnotations,
    annotationColor,
    setAnnotationColor,
    strokeWidth,
    opacity,
    fontSize,
    fontFamily,
    bold,
    italic,
  } = useSnipasteStore();

  const canvasRef = useRef<HTMLCanvasElement>(null);
  const imgRef = useRef<HTMLImageElement>(null);
  const magnifierRef = useRef<HTMLCanvasElement>(null);
  const loupeRef = useRef<HTMLCanvasElement>(null);
  const toolbarRef = useRef<HTMLDivElement>(null);
  const monitorRef = useRef(initMonitor());
  const monitorsRef = useRef<{ x: number; y: number; width: number; height: number }[]>([]);
  const lastDetectRef = useRef(0);
  const lastAdoptRef = useRef(0);
  const editingRef = useRef(false);
  editingRef.current = editing !== null;
  // 背景当前显示的是不是历史回放帧：是则 OCR/保存/复制/贴图都裁「显示中的这张图」，
  // 而不是本轮会话的冻结图（两者可能是不同内容，裁错就是静默返回错误结果）
  const sourceIsHistoryRef = useRef(false);

  // CSS↔全局物理坐标换算（dpr 与该屏 scale 一致，沿用分支已验证手法）
  const dpr = window.devicePixelRatio || 1;

  // 诊断：挂载时先报一次视口。覆盖层若只盖住屏幕上一条，这行能区分
  // 「窗口不对」和「窗口对了但 webview 视口没跟上」。
  useEffect(() => {
    invoke('snipaste_report_viewport', {
      payload: JSON.stringify({
        stage: 'mount',
        innerW: window.innerWidth,
        innerH: window.innerHeight,
        dpr,
        screenW: window.screen.width,
        screenH: window.screen.height,
        monitor: monitorRef.current,
      }),
    }).catch(() => {});
  }, [dpr]);

  const toGlobal = useCallback((cssX: number, cssY: number) => ({
    x: monitorRef.current.x + cssX * dpr,
    y: monitorRef.current.y + cssY * dpr,
  }), [dpr]);
  const toLocalX = useCallback((gx: number) => (gx - monitorRef.current.x) / dpr, [dpr]);
  const toLocalY = useCallback((gy: number) => (gy - monitorRef.current.y) / dpr, [dpr]);

  // 选区（本地 CSS 视角，由全局广播换算；跨屏时坐标可能在视口外，遮罩/边框公式天然兼容）
  const isDragging = globalSel.dragging;
  const selection: Selection | null = globalSel.start ? {
    startX: toLocalX(globalSel.start[0]),
    startY: toLocalY(globalSel.start[1]),
    endX: toLocalX(globalSel.current[0]),
    endY: toLocalY(globalSel.current[1]),
  } : null;

  // 全局物理矩形（跨屏裁剪/贴图/工具栏归属判断用）
  const gRect = globalSel.start ? (() => {
    const sx = globalSel.start![0];
    const sy = globalSel.start![1];
    return {
      x: Math.min(sx, globalSel.current[0]),
      y: Math.min(sy, globalSel.current[1]),
      width: Math.abs(globalSel.current[0] - sx),
      height: Math.abs(globalSel.current[1] - sy),
    };
  })() : null;

  // 工具栏归属：选区中心落在哪块屏，就由那块屏的窗口显示（跨屏选区只出现一个工具栏）
  const ownBounds = {
    x: monitorRef.current.x,
    y: monitorRef.current.y,
    w: window.innerWidth * dpr,
    h: window.innerHeight * dpr,
  };
  const showToolbar = !!(gRect && !isDragging && !selDrag
    && gRect.x + gRect.width / 2 >= ownBounds.x && gRect.x + gRect.width / 2 < ownBounds.x + ownBounds.w
    && gRect.y + gRect.height / 2 >= ownBounds.y && gRect.y + gRect.height / 2 < ownBounds.y + ownBounds.h);

  // 会话驱动加载：窗口可被预创建并在多轮会话间复用，所以「取图」不能绑在
  // mount 上（那时可能根本没有会话），而是每次会话开始（session-reset 事件）
  // 或挂载后发现会话已在进行（snapshot）才加载。
  const applySessionMode = useCallback((mode: string | null) => {
    setIsInstant(mode === 'instant');
    setIsLongScreenshot(mode === 'long');
  }, []);

  const loadDisplayImage = useCallback(async () => {
    // 新一轮会话必然是冻结帧，重置历史回放态与上一轮残留状态
    sourceIsHistoryRef.current = false;
    setImageSrc('');
    setFramesReady(false);
    setGlobalSel({ dragging: false, start: null, current: [0, 0] });
    setSelectedId(null);
    setDetectRect(null);
    setEditing(null);
    setSelDrag(null);
    setPicking(false);
    setShowColorPicker(false);
    setShowStylePanel(false);
    setIsDrawing(false);
    setDrawStart(null);
    setDrawEnd(null);
    setCurrentPoints([]);
    setIsMoving(false);
    setIsResizing(false);
    // 工具与颜色是上一轮的编辑意图，新会话从干净状态开始；
    // 否则上一轮选中的「文字」会让本轮第一次拖选变成点开输入框
    setActiveTool(null);
    clearAnnotations();

    const myIndex = monitorRef.current.index;
    const tryFetch = async (): Promise<boolean> => {
      try {
        const base64 = await invoke<string>('snipaste_get_monitor_display_base64', { index: myIndex });
        setImageSrc(`data:image/jpeg;base64,${base64}`);
        setFramesReady(true);
        return true;
      } catch {
        return false;
      }
    };

    // 会话显示器列表随会话刷新（跨屏选区判断用）
    invoke<{ x: number; y: number; width: number; height: number }[]>('snipaste_get_monitors')
      .then((ms) => { monitorsRef.current = ms; })
      .catch(() => {});

    // 先直接查一次；还没编码好就等 frame-ready 事件，避免固定轮询间隔带来的额外等待
    if (await tryFetch()) return;
    let timer: number | undefined;
    const un = await listen<number>('snipaste-frame-ready', async (e) => {
      if (e.payload !== myIndex) return;
      if (await tryFetch()) {
        if (timer !== undefined) clearInterval(timer);
        un();
      }
    });
    // 事件可能在本窗口注册监听之前就发完了（复用窗口时编码很快）：注册后补查一次，
    // 再以 300ms 轮询兜底。之前事件一丢，第二次截图就会一直停在「正在截取屏幕…」。
    if (await tryFetch()) { un(); return; }
    timer = window.setInterval(async () => {
      if (await tryFetch()) { clearInterval(timer); un(); }
    }, 300);
    // 兜底：编码异常时别让监听/轮询泄漏
    setTimeout(() => { if (timer !== undefined) clearInterval(timer); un(); }, 8000);
  }, [clearAnnotations, setActiveTool]);

  useEffect(() => {
    let cancelled = false;
    const un = listen<{ mode: string }>('snipaste-session-reset', (e) => {
      if (cancelled) return;
      applySessionMode(e.payload.mode);
      void loadDisplayImage();
    });
    // 补事件竞态：窗口创建晚于事件发出时，靠快照自恢复
    invoke<{ active: boolean; mode: string | null }>('snipaste_session_snapshot')
      .then((snap) => {
        if (cancelled || !snap.active || !snap.mode) return;
        applySessionMode(snap.mode);
        void loadDisplayImage();
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      un.then((f) => f()).catch(() => {});
    };
  }, [applySessionMode, loadDisplayImage]);

  // 覆盖层被隐藏时立刻清掉上一轮的冻结帧：窗口复用且 session-reset 事件被
  // 隐藏页节流时，第二次截图会先闪一下旧画面再换成新帧，看起来像「要重新取图」。
  useEffect(() => {
    const onVisibility = () => {
      if (document.visibilityState === 'hidden') {
        setImageSrc('');
        setFramesReady(false);
      }
    };
    document.addEventListener('visibilitychange', onVisibility);
    return () => document.removeEventListener('visibilitychange', onVisibility);
  }, []);

  // 订阅 Rust 广播的选区状态
  useEffect(() => {
    const un = listen<GlobalSelection>('snipaste-selection', (e) => setGlobalSel(e.payload));
    return () => { un.then((f) => f()).catch(() => {}); };
  }, []);

  // URL 参数缺失（开发直接开窗口）时退回 outerPosition
  useEffect(() => {
    if (monitorRef.current.fromUrl) return;
    getCurrentWindow().outerPosition()
      .then((p) => { monitorRef.current.x = p.x; monitorRef.current.y = p.y; })
      .catch((err) => console.error('outerPosition failed:', err));
  }, []);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 1600);
  }, []);

  // 指针事件上报（全局物理坐标，Rust 广播回所有窗口）
  const reportPointer = useCallback((kind: 'down' | 'move' | 'up', e: React.MouseEvent) => {
    const g = toGlobal(e.clientX, e.clientY);
    void invoke('snipaste_select_event', { kind, x: g.x, y: g.y }).catch(() => {});
  }, [toGlobal]);

  // 采纳一个完整矩形（移动/缩放选区用）：16ms 节流，Rust 广播回各屏
  const adoptRect = useCallback((x: number, y: number, w: number, h: number, force = false) => {
    const now = Date.now();
    if (!force && now - lastAdoptRef.current < 16) return;
    lastAdoptRef.current = now;
    void invoke('snipaste_select_event', { kind: 'adopt', x, y, w, h }).catch(() => {});
  }, []);

  // 历史回放：,/. 在最近截图间切换
  const stepHistory = useCallback(async (delta: number) => {
    try {
      const base64 = await invoke<string>('snipaste_history_step', { delta });
      setImageSrc(`data:image/png;base64,${base64}`);
      sourceIsHistoryRef.current = true;
      setSelectedId(null);
      clearAnnotations();
      setDetectRect(null);
      // 选区是会话级状态，历史切换后一并清空
      void invoke('snipaste_select_event', { kind: 'clear' }).catch(() => {});
    } catch (err) {
      console.error('history failed:', err);
    }
  }, [clearAnnotations]);

  // 窗口自动检测：光标下窗口高亮（物理坐标 = 本屏原点 + CSS×dpr）
  const detectWindowAt = useCallback(async (cssX: number, cssY: number) => {
    const now = Date.now();
    if (now - lastDetectRef.current < 60) return;
    lastDetectRef.current = now;
    try {
      const g = toGlobal(cssX, cssY);
      const r = await invoke<DetectRectRaw | null>('snipaste_detect_window', {
        x: Math.round(g.x),
        y: Math.round(g.y),
      });
      setDetectRect(r ? {
        left: (r.x - monitorRef.current.x) / dpr,
        top: (r.y - monitorRef.current.y) / dpr,
        width: r.width / dpr,
        height: r.height / dpr,
      } : null);
    } catch {
      /* 检测失败静默忽略 */
    }
  }, [toGlobal, dpr]);

  // 取色模式跟手放大镜：在独立画布上绘制，避免和标注层互相清屏
  const drawLoupeAt = useCallback((cssX: number, cssY: number) => {
    const canvas = loupeRef.current;
    const img = imgRef.current;
    if (!canvas || !img) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, canvas.clientWidth, canvas.clientHeight);
    drawLoupe(ctx, img, cssX, cssY, { dpr, cssW: canvas.clientWidth, cssH: canvas.clientHeight });
  }, [dpr]);

  // 取色层画布尺寸只随 picking 变化：4K 全屏画布每次 mousemove 重新分配太贵
  useLayoutEffect(() => {
    if (!picking) return;
    const canvas = loupeRef.current;
    if (!canvas) return;
    canvas.width = canvas.clientWidth * dpr;
    canvas.height = canvas.clientHeight * dpr;
  }, [picking, dpr]);

  const copyPickedColor = useCallback(async (cssX: number, cssY: number) => {
    const img = imgRef.current;
    if (!img) return;
    const info = pickColorFromImage(img, cssX, cssY, dpr);
    if (!info) return;
    try {
      await navigator.clipboard.writeText(info.hex);
      showToast(`已复制 ${info.hex}`);
    } catch {
      showToast(info.hex);
    }
  }, [showToast, dpr]);

  // 正在拖的标注草稿：预览必须跟着鼠标走，松手再由 mouseup 落成正式标注
  const draft: Annotation | null = (() => {
    if (!isDrawing || !drawStart || !activeTool) return null;
    const base: Annotation = {
      id: 'draft',
      type: activeTool,
      x: drawStart.x,
      y: drawStart.y,
      color: annotationColor,
      strokeWidth,
      opacity,
    };
    if (activeTool === 'pen' || activeTool === 'highlighter') {
      return currentPoints.length > 0 ? { ...base, points: currentPoints } : null;
    }
    if (!drawEnd) return null;
    if (activeTool === 'line' || activeTool === 'arrow') {
      return { ...base, endX: drawEnd.x, endY: drawEnd.y };
    }
    return { ...base, width: drawEnd.x - drawStart.x, height: drawEnd.y - drawStart.y };
  })();

  // 选区矩形（CSS）
  const rect = selection ? {
    left: Math.min(selection.startX, selection.endX),
    top: Math.min(selection.startY, selection.endY),
    width: Math.abs(selection.endX - selection.startX),
    height: Math.abs(selection.endY - selection.startY),
  } : null;

  // 标注画布尺寸只随视口变化设置一次；绘制时只 clear + 重画。
  // 之前每次重绘都改 canvas.width/height，等于每帧重新分配一张 4K 位图，拖拽必然发滞。
  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    canvas.width = window.innerWidth;
    canvas.height = window.innerHeight;
  }, [imageSrc]);

  // 绘制画布（已落定的标注 + 正在拖的草稿 + 选中框）
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    ctx.clearRect(0, 0, canvas.width, canvas.height);

    const source = imgRef.current ?? undefined;
    for (const annotation of annotations) {
      drawAnnotation(ctx, annotation, source);
    }
    if (draft) drawAnnotation(ctx, draft, source);

    if (selectedId) {
      const selected = annotations.find(a => a.id === selectedId);
      if (selected) {
        ctx.save();
        ctx.strokeStyle = '#007AFF';
        ctx.lineWidth = 2;
        ctx.setLineDash([5, 5]);

        if (selected.width !== undefined && selected.height !== undefined) {
          ctx.strokeRect(selected.x - 2, selected.y - 2, selected.width + 4, selected.height + 4);
          ctx.setLineDash([]);
          ctx.fillStyle = '#007AFF';
          for (const handle of getResizeHandles(selected)) {
            ctx.beginPath();
            ctx.arc(handle.x, handle.y, 5, 0, Math.PI * 2);
            ctx.fill();
          }
        } else if (selected.endX !== undefined && selected.endY !== undefined) {
          ctx.strokeRect(
            Math.min(selected.x, selected.endX) - 2,
            Math.min(selected.y, selected.endY) - 2,
            Math.abs(selected.endX - selected.x) + 4,
            Math.abs(selected.endY - selected.y) + 4
          );
        } else if (selected.type === 'text') {
          const lines = (selected.text ?? '').split('\n');
          const textWidth = Math.max(5, ...lines.map(l => l.length)) * 9;
          ctx.strokeRect(selected.x - 2, selected.y - lines.length * 20 - 4, textWidth + 4, lines.length * 20 + 6);
        }

        ctx.restore();
      }
    }
  }, [annotations, draft, selectedId]);

  // 常驻放大镜：左下角固定卡片，跟随光标显示像素与颜色
  useEffect(() => {
    const canvas = magnifierRef.current;
    if (!canvas) return;
    const cssW = 136;
    const cssH = 176;
    canvas.width = cssW * dpr;
    canvas.height = cssH * dpr;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, cssW, cssH);
    // 与 render 里的 showMagnifier 同条件：隐藏时别白画
    if (!imageSrc || !cursor || picking || editing || activeTool) return;
    drawMagnifier(ctx, imgRef.current, cursor.x, cursor.y, { cssW, cssH, dpr, margin: 0 });
  }, [cursor, imageSrc, dpr, picking, editing, activeTool]);

  // 工具栏尺寸实测（首次渲染与字号变化时更新落位）
  useLayoutEffect(() => {
    const el = toolbarRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    if (Math.abs(r.width - toolbarSize.w) > 0.5 || Math.abs(r.height - toolbarSize.h) > 0.5) {
      setToolbarSize({ w: r.width, h: r.height });
    }
  }, [showToolbar, toolbarSize.w, toolbarSize.h, isLongScreenshot]);

  // 工具栏落位：优先选区下方，放不下挪到上方，水平方向夹在屏幕内
  const barPos = useMemo(() => {
    if (!rect) return null;
    const gap = 10;
    const margin = 8;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const w = toolbarSize.w || 640;
    const h = toolbarSize.h || 40;
    let left = rect.left + rect.width / 2 - w / 2;
    left = Math.min(Math.max(margin, left), Math.max(margin, vw - w - margin));
    let top = rect.top + rect.height + gap;
    let above = false;
    if (top + h > vh - margin) {
      top = rect.top - h - gap;
      above = true;
    }
    top = Math.max(margin, top);
    return { left, top, above };
  }, [rect, toolbarSize]);

  // 选区是否跨屏（与超过一块会话显示器相交时无法用窗口局部标注导出）
  const selectionCrosses = useCallback(() => {
    if (!gRect) return false;
    const ms = monitorsRef.current;
    if (ms.length === 0) return false;
    const x2 = gRect.x + gRect.width;
    const y2 = gRect.y + gRect.height;
    let count = 0;
    for (const m of ms) {
      if (gRect.x < m.x + m.width && x2 > m.x && gRect.y < m.y + m.height && y2 > m.y) count++;
    }
    return count > 1;
  }, [gRect]);

  // ---- 鼠标交互 ----
  const handleMouseDown = useCallback((e: React.MouseEvent) => {
    if (e.button !== 0) return;
    if (editing) return; // 内联编辑器自己处理
    // 点画布即收起样式/调色浮层
    if (showStylePanel) setShowStylePanel(false);
    if (showColorPicker) setShowColorPicker(false);

    // 取色模式：复制颜色
    if (picking) {
      void copyPickedColor(e.clientX, e.clientY);
      return;
    }

    // 文字工具：在点击处开内联输入。
    // preventDefault 阻止浏览器在 mousedown 默认动作里把焦点移回 body——
    // 否则刚挂载的 textarea 立刻 blur，等于点了没反应。
    if (activeTool === 'text') {
      e.preventDefault();
      setEditing({ x: e.clientX, y: e.clientY, value: '' });
      return;
    }

    // 有活动绘图工具：开始绘制（标注是窗口局部状态，不走会话）
    if (activeTool) {
      setIsDrawing(true);
      const point = { x: e.clientX, y: e.clientY };
      setDrawStart(point);
      setDrawEnd(point);
      if (activeTool === 'pen' || activeTool === 'highlighter') {
        setCurrentPoints([point]);
      }
      return;
    }

    // 调整/移动已有标注
    if (selectedId) {
      const selected = annotations.find(a => a.id === selectedId);
      if (selected) {
        for (const handle of getResizeHandles(selected)) {
          if (Math.abs(e.clientX - handle.x) < 8 && Math.abs(e.clientY - handle.y) < 8) {
            setIsResizing(true);
            setResizeHandle(handle.id);
            setResizeStart({ x: e.clientX, y: e.clientY });
            return;
          }
        }
        if (hitTestAnnotation(annotations, e.clientX, e.clientY)?.id === selectedId) {
          setIsMoving(true);
          setMoveStart({ x: e.clientX, y: e.clientY });
          return;
        }
      }
    }

    const hit = hitTestAnnotation(annotations, e.clientX, e.clientY);
    if (hit) {
      setSelectedId(hit.id);
      return;
    }

    // 选区编辑：手柄缩放 / 内部拖动（instant 模式松手即识别，不进入编辑态）
    if (rect && !isInstant && gRect) {
      const mode = hitSelectionHandle(e.clientX, e.clientY, rect);
      if (mode) {
        setSelDrag({
          mode,
          startX: e.clientX,
          startY: e.clientY,
          base: { x: gRect.x, y: gRect.y, w: gRect.width, h: gRect.height },
        });
        setSelectedId(null);
        return;
      }
    }

    // 否则开始新选区（上报 Rust，广播回来渲染）
    setSelectedId(null);
    reportPointer('down', e);
  }, [activeTool, selectedId, annotations, picking, copyPickedColor, reportPointer, rect, isInstant, gRect, editing, showStylePanel, showColorPicker]);

  // 选区夹取边界：本轮会话全部显示器的并集（跨屏选区移动时不能按单屏截断）
  const selBounds = useCallback(() => {
    const ms = monitorsRef.current;
    let left = monitorRef.current.x;
    let top = monitorRef.current.y;
    let right = left + window.innerWidth * dpr;
    let bottom = top + window.innerHeight * dpr;
    if (ms.length > 0) {
      left = Math.min(...ms.map((m) => m.x));
      top = Math.min(...ms.map((m) => m.y));
      right = Math.max(...ms.map((m) => m.x + m.width));
      bottom = Math.max(...ms.map((m) => m.y + m.height));
    }
    return { left, top, right, bottom };
  }, [dpr]);

  // 选区拖动/缩放的几何计算（全局物理坐标）
  const applySelDrag = useCallback((base: SelDrag['base'], mode: SelHandle, dx: number, dy: number, force: boolean) => {
    const { left, top, right, bottom } = selBounds();
    let { x, y, w, h } = base;
    if (mode === 'move') {
      // 移动只夹位置，不改尺寸（否则贴边拖会把选区越拖越小）
      x = Math.max(left, Math.min(x + dx, right - w));
      y = Math.max(top, Math.min(y + dy, bottom - h));
    } else {
      // 缩放：固定对边，只夹被拖的那条边
      const fixedRight = base.x + base.w;
      const fixedBottom = base.y + base.h;
      if (mode.includes('w')) {
        x = Math.max(left, Math.min(base.x + dx, fixedRight - 10));
        w = fixedRight - x;
      }
      if (mode.includes('e')) {
        w = Math.max(10, Math.min(base.w + dx, right - x));
      }
      if (mode.includes('n')) {
        y = Math.max(top, Math.min(base.y + dy, fixedBottom - 10));
        h = fixedBottom - y;
      }
      if (mode.includes('s')) {
        h = Math.max(10, Math.min(base.h + dy, bottom - y));
      }
    }
    adoptRect(x, y, w, h, force);
  }, [selBounds, adoptRect]);

  const handleMouseMove = useCallback((e: React.MouseEvent) => {
    setCursor({ x: e.clientX, y: e.clientY });

    if (picking) {
      drawLoupeAt(e.clientX, e.clientY);
      return;
    }

    // 选区拖动/缩放
    if (selDrag) {
      const g = toGlobal(e.clientX, e.clientY);
      const sg = toGlobal(selDrag.startX, selDrag.startY);
      applySelDrag(selDrag.base, selDrag.mode, g.x - sg.x, g.y - sg.y, false);
      return;
    }

    // 窗口自动检测：空闲状态下高亮光标下窗口
    if (!isDragging && !isDrawing && !isMoving && !isResizing && !activeTool && !selection) {
      void detectWindowAt(e.clientX, e.clientY);
    }

    // 移动标注
    if (isMoving && selectedId && moveStart) {
      const dx = e.clientX - moveStart.x;
      const dy = e.clientY - moveStart.y;
      const annotation = annotations.find(a => a.id === selectedId);
      if (annotation) {
        const updates: Partial<Annotation> = {
          x: annotation.x + dx,
          y: annotation.y + dy,
        };
        if (annotation.endX !== undefined && annotation.endY !== undefined) {
          updates.endX = annotation.endX + dx;
          updates.endY = annotation.endY + dy;
        }
        if (annotation.points) {
          updates.points = annotation.points.map(p => ({ x: p.x + dx, y: p.y + dy }));
        }
        updateAnnotation(selectedId, updates);
        setMoveStart({ x: e.clientX, y: e.clientY });
      }
      return;
    }

    // 调整标注大小
    if (isResizing && selectedId && resizeStart && resizeHandle) {
      const dx = e.clientX - resizeStart.x;
      const dy = e.clientY - resizeStart.y;
      const annotation = annotations.find(a => a.id === selectedId);
      if (annotation && annotation.width !== undefined && annotation.height !== undefined) {
        let newX = annotation.x;
        let newY = annotation.y;
        let newWidth = annotation.width;
        let newHeight = annotation.height;

        if (resizeHandle.includes('w')) { newX += dx; newWidth -= dx; }
        if (resizeHandle.includes('e')) { newWidth += dx; }
        if (resizeHandle.includes('n')) { newY += dy; newHeight -= dy; }
        if (resizeHandle.includes('s')) { newHeight += dy; }

        updateAnnotation(selectedId, { x: newX, y: newY, width: newWidth, height: newHeight });
        setResizeStart({ x: e.clientX, y: e.clientY });
      }
      return;
    }

    // 绘制中
    if (isDrawing && drawStart) {
      const point = { x: e.clientX, y: e.clientY };
      setDrawEnd(point);
      if (activeTool === 'pen' || activeTool === 'highlighter') {
        setCurrentPoints(prev => [...prev, point]);
      }
      return;
    }

    // 选区模式：任何窗口都转发 move（覆盖层铺满全部屏，跨屏拖拽时事件
    // 会落到光标所在的那块屏，不需要全局鼠标钩子）
    if (!isDragging) return;
    reportPointer('move', e);
  }, [isResizing, selectedId, resizeStart, resizeHandle, annotations, isDrawing, drawStart, activeTool, isDragging, picking, detectWindowAt, selection, reportPointer, selDrag, toGlobal, applySelDrag, drawLoupeAt]);

  const handleMouseUp = useCallback((e: React.MouseEvent) => {
    // 选区拖动/缩放收尾：最终矩形强制提交一次，保证广播落地
    if (selDrag) {
      const g = toGlobal(e.clientX, e.clientY);
      const sg = toGlobal(selDrag.startX, selDrag.startY);
      applySelDrag(selDrag.base, selDrag.mode, g.x - sg.x, g.y - sg.y, true);
      setSelDrag(null);
      return;
    }

    if (isMoving) { setIsMoving(false); setMoveStart(null); return; }
    if (isResizing) { setIsResizing(false); setResizeHandle(null); setResizeStart(null); return; }

    if (isDrawing && drawStart && drawEnd && activeTool) {
      const newAnnotation: Annotation = {
        id: Date.now().toString(),
        type: activeTool,
        x: drawStart.x,
        y: drawStart.y,
        color: annotationColor,
        strokeWidth,
        opacity,
      };

      switch (activeTool) {
        case 'pen':
        case 'highlighter':
          newAnnotation.points = currentPoints;
          break;
        case 'line':
        case 'arrow':
          newAnnotation.endX = drawEnd.x;
          newAnnotation.endY = drawEnd.y;
          break;
        case 'rectangle':
        case 'ellipse':
        case 'mosaic':
        case 'blur':
          newAnnotation.width = drawEnd.x - drawStart.x;
          newAnnotation.height = drawEnd.y - drawStart.y;
          break;
      }

      addAnnotation(newAnnotation);
      setIsDrawing(false);
      setDrawStart(null);
      setDrawEnd(null);
      setCurrentPoints([]);
      return;
    }

    if (!isDragging || !globalSel.start) return;
    const startLocalX = toLocalX(globalSel.start[0]);
    const startLocalY = toLocalY(globalSel.start[1]);
    const width = Math.abs(e.clientX - startLocalX);
    const height = Math.abs(e.clientY - startLocalY);
    if (width > 10 && height > 10) {
      reportPointer('up', e);
    } else if (detectRect) {
      // 近似单击：采纳检测到的窗口区域（全局物理矩形直接上报）
      void invoke('snipaste_select_event', {
        kind: 'adopt',
        x: monitorRef.current.x + detectRect.left * dpr,
        y: monitorRef.current.y + detectRect.top * dpr,
        w: detectRect.width * dpr,
        h: detectRect.height * dpr,
      }).catch(() => {});
      setDetectRect(null);
    } else if (isInstant) {
      reportPointer('up', e);
    } else {
      void invoke('snipaste_select_event', { kind: 'clear' }).catch(() => {});
    }
  }, [isMoving, isResizing, isDrawing, drawStart, drawEnd, activeTool, currentPoints, annotationColor, strokeWidth, opacity, isDragging, globalSel, toLocalX, toLocalY, reportPointer, detectRect, isInstant, dpr, selDrag, toGlobal, applySelDrag]);

  // 内联文字提交
  const commitEditing = useCallback((text: string) => {
    if (!editing) return;
    if (text) {
      if (editing.id) {
        updateAnnotation(editing.id, { text });
      } else {
        addAnnotation({
          id: Date.now().toString(),
          type: 'text',
          x: editing.x,
          y: editing.y,
          color: annotationColor,
          strokeWidth,
          opacity,
          fontSize,
          fontFamily,
          bold,
          italic,
          text,
        });
      }
    }
    setEditing(null);
  }, [editing, updateAnnotation, addAnnotation, annotationColor, strokeWidth, opacity, fontSize, fontFamily, bold, italic]);

  // 逐级退出：取色/调色板 → 工具 → 整个会话。ESC 与右键共用。
  const escapeAction = useCallback(() => {
    if (picking) { setPicking(false); return; }
    if (showColorPicker) { setShowColorPicker(false); return; }
    if (showStylePanel) { setShowStylePanel(false); return; }
    if (activeTool) {
      setActiveTool(null);
      setIsDrawing(false);
      setDrawStart(null);
      setDrawEnd(null);
      setCurrentPoints([]);
      return;
    }
    void invoke('snipaste_cancel').catch(() => {});
  }, [picking, showColorPicker, showStylePanel, activeTool, setActiveTool]);

  // ESC / 快捷键 / 方向键微调
  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (editingRef.current) return; // 编辑器自己处理 Enter/Esc
      const mod = e.ctrlKey || e.metaKey;

      if (e.key === 'Escape') {
        escapeAction();
        return;
      }

      if (e.key === 'c' || e.key === 'C') {
        if (!mod && !activeTool) {
          setPicking(v => !v);
          setDetectRect(null);
        }
        return;
      }
      if (e.key === ',' || e.key === '.') {
        if (!mod) stepHistory(e.key === ',' ? -1 : 1);
        return;
      }
      if (e.key.toLowerCase() === 'z' && mod) {
        e.preventDefault();
        if (e.shiftKey) redoAnnotation(); else undoAnnotation();
        return;
      }
      if (e.key.toLowerCase() === 'y' && mod) {
        e.preventDefault();
        redoAnnotation();
        return;
      }
      if (e.key === 'Delete' && selectedId) {
        removeAnnotation(selectedId);
        setSelectedId(null);
        return;
      }

      // 方向键微调选区：默认移动 1px，Shift 改尺寸（Snipaste 手感）
      if (rect && gRect && !activeTool && !picking && !isInstant && e.key.startsWith('Arrow')) {
        e.preventDefault();
        const step = e.shiftKey ? 10 : 1;
        const dx = e.key === 'ArrowLeft' ? -step : e.key === 'ArrowRight' ? step : 0;
        const dy = e.key === 'ArrowUp' ? -step : e.key === 'ArrowDown' ? step : 0;
        const base = { x: gRect.x, y: gRect.y, w: gRect.width, h: gRect.height };
        if (e.shiftKey) {
          // 固定左上角改尺寸：右键/下键放大，左键/上键缩小；同样夹在显示器并集内
          const b = selBounds();
          const w = Math.max(10, Math.min(base.w + dx, b.right - base.x));
          const h = Math.max(10, Math.min(base.h + dy, b.bottom - base.y));
          adoptRect(base.x, base.y, w, h, true);
        } else {
          applySelDrag(base, 'move', dx, dy, true);
        }
        return;
      }

      // 工具热键（title 里一直写着但从未绑定）
      if (!mod && !e.altKey) {
        const tool = TOOL_KEYS[e.key.toLowerCase()];
        if (tool) {
          e.preventDefault();
          setActiveTool(activeTool === tool ? null : tool);
          setPicking(false);
        }
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [activeTool, undoAnnotation, redoAnnotation, selectedId, picking, stepHistory, selection, rect, gRect, isInstant, applySelDrag, adoptRect, selBounds, removeAnnotation, setActiveTool, escapeAction]);

  // 双击已有文字标注 → 内联编辑
  const handleDoubleClick = useCallback((e: React.MouseEvent) => {
    if (activeTool || editing) return;
    const hit = hitTestAnnotation(annotations, e.clientX, e.clientY);
    if (hit && hit.type === 'text') {
      // 编辑已有文字时沿用该标注自己的字形，编辑器里所见即所得
      setEditing({
        x: hit.x, y: hit.y, id: hit.id, value: hit.text ?? '',
        fontSize: hit.fontSize, fontFamily: hit.fontFamily, bold: hit.bold, italic: hit.italic,
      });
    }
  }, [activeTool, annotations, editing]);

  // 生成带标注的图片（物理像素分辨率：CSS 坐标 × devicePixelRatio 映射到背景图）。
  // 仅用于选区完整落在本屏内的场景；跨屏选区走 Rust 的 crop_session。
  const generateAnnotatedImage = useCallback(async (sel: Selection): Promise<string> => {
    const x = Math.min(sel.startX, sel.endX);
    const y = Math.min(sel.startY, sel.endY);
    const width = Math.abs(sel.endX - sel.startX);
    const height = Math.abs(sel.endY - sel.startY);
    const px = Math.round(x * dpr);
    const py = Math.round(y * dpr);
    const pw = Math.max(1, Math.round(width * dpr));
    const ph = Math.max(1, Math.round(height * dpr));

    const tempCanvas = document.createElement('canvas');
    tempCanvas.width = pw;
    tempCanvas.height = ph;
    const ctx = tempCanvas.getContext('2d');
    if (!ctx) throw new Error('Failed to create canvas');

    const img = new Image();
    img.src = imageSrc;
    await new Promise((resolve) => { img.onload = resolve; });
    ctx.setTransform(1, 0, 0, 1, -px, -py);
    ctx.drawImage(img, 0, 0);

    ctx.setTransform(dpr, 0, 0, dpr, -px, -py);
    // 马赛克/模糊从同一张背景图采样，预览与成图一致
    const source = imgRef.current ?? undefined;
    for (const annotation of annotations) {
      drawAnnotation(ctx, annotation, source);
    }
    if (draft) drawAnnotation(ctx, draft, source);
    ctx.setTransform(1, 0, 0, 1, 0, 0);

    return tempCanvas.toDataURL('image/png').split(',')[1];
  }, [imageSrc, annotations, dpr]);

  const handleCancel = useCallback(async () => {
    try {
      await invoke('snipaste_cancel');
    } catch (err) {
      console.error('Cancel failed:', err);
    }
  }, []);

  // 跨屏选区的拼合裁剪（无标注，Rust 侧按全局物理坐标无缝重建）。
  // 历史回放态不用它：显示的是某一张历史帧，必须裁显示中的那张图。
  const cropSession = useCallback(async () => {
    if (!gRect) throw new Error('没有选区');
    return invoke<CropOutput>('snipaste_crop_session', {
      rect: { x: gRect.x, y: gRect.y, width: gRect.width, height: gRect.height },
    });
  }, [gRect]);

  const handleSave = useCallback(async () => {
    if (!gRect || !selection) return;
    try {
      if (selectionCrosses() && !sourceIsHistoryRef.current) {
        const out = await cropSession();
        await invoke('snipaste_save_screenshot', { data: Array.from(base64ToBytes(out.base64)) });
        showToast('跨屏选区已保存（不含标注）');
        await invoke('snipaste_finish');
        return;
      }
      const imageData = await generateAnnotatedImage(selection);
      await invoke('snipaste_save_screenshot', { data: Array.from(base64ToBytes(imageData)) });
      await invoke('snipaste_finish');
    } catch (err) {
      console.error('Save failed:', err);
    }
  }, [gRect, selection, selectionCrosses, cropSession, generateAnnotatedImage, showToast]);

  const handleCopy = useCallback(async () => {
    if (!gRect || !selection) return;
    try {
      const cross = selectionCrosses() && !sourceIsHistoryRef.current;
      const imageData = cross
        ? (await cropSession()).base64
        : await generateAnnotatedImage(selection);
      await invoke('snipaste_copy_to_clipboard', { data: Array.from(base64ToBytes(imageData)) });
      if (cross) showToast('跨屏选区已复制（不含标注）');
      await invoke('snipaste_finish');
    } catch (err) {
      console.error('Copy failed:', err);
    }
  }, [gRect, selection, selectionCrosses, cropSession, generateAnnotatedImage, showToast]);

  const handlePin = useCallback(async () => {
    if (!gRect || !selection) return;
    try {
      const cross = selectionCrosses() && !sourceIsHistoryRef.current;
      const imageData = cross
        ? (await cropSession()).base64
        : await generateAnnotatedImage(selection);
      await invoke('snipaste_create_pin', {
        imageData,
        x: gRect.x,
        y: gRect.y,
        width: gRect.width,
        height: gRect.height,
      });
      // 贴图即成品：收起覆盖层但不弹主窗口（Snipaste 行为）
      await invoke('snipaste_finish_pin');
    } catch (err) {
      console.error('Pin failed:', err);
      showToast(`贴图失败：${err}`);
    }
  }, [gRect, selection, selectionCrosses, cropSession, generateAnnotatedImage, showToast]);

  const handleOCR = useCallback(async () => {
    if (!gRect || !selection || !rect) return;
    try {
      const cropPath = sourceIsHistoryRef.current
        ? await invoke<string>('snipaste_crop_region', {
            x: Math.max(0, Math.round(rect.left * dpr)),
            y: Math.max(0, Math.round(rect.top * dpr)),
            width: Math.max(1, Math.round(rect.width * dpr)),
            height: Math.max(1, Math.round(rect.height * dpr)),
          })
        : (await cropSession()).path;
      await emit('snipaste-ocr', { path: cropPath });
      await invoke('snipaste_finish');
    } catch (err) {
      console.error('OCR failed:', err);
    }
  }, [gRect, selection, rect, cropSession, dpr]);

  const handleContinueLongScreenshot = useCallback(async () => {
    try {
      await invoke<string>('snipaste_capture_next');
      const base64 = await invoke<string>('snipaste_get_screenshot_base64');
      setImageSrc(`data:image/png;base64,${base64}`);
      void invoke('snipaste_select_event', { kind: 'clear' }).catch(() => {});
    } catch (err) {
      console.error('Continue long screenshot failed:', err);
    }
  }, []);

  const handleFinishLongScreenshot = useCallback(async () => {
    try {
      const stitchedPath = await invoke<string>('snipaste_stitch_screenshots');
      await emit('snipaste-stitched', { path: stitchedPath });
      await invoke('snipaste_finish');
    } catch (err) {
      console.error('Finish long screenshot failed:', err);
    }
  }, []);

  const toolIcon: Record<AnnotationType, React.ReactNode> = {
    pen: <IconPen size={16} />,
    line: <IconLine size={16} />,
    arrow: <IconArrow size={16} />,
    rectangle: <IconRect size={16} />,
    ellipse: <IconEllipse size={16} />,
    highlighter: <IconHighlighter size={16} />,
    text: <IconText size={16} />,
    mosaic: <IconMosaic size={16} />,
    blur: <IconBlur size={16} />,
  };
  const toolTitle: Record<AnnotationType, string> = {
    pen: '画笔 (P)', line: '直线 (L)', arrow: '箭头 (A)', rectangle: '矩形 (R)', ellipse: '椭圆 (E)',
    highlighter: '荧光笔 (H)', text: '文字 (T)', mosaic: '马赛克 (M)', blur: '模糊 (B)',
  };
  const toolOrder: AnnotationType[] = ['pen', 'line', 'arrow', 'rectangle', 'ellipse', 'highlighter', 'text', 'mosaic', 'blur'];

  // 十字准线只在「可框选」的干净状态出现
  const showCrosshair = !!imageSrc && !picking && !activeTool && !editing;
  const showMagnifier = !!imageSrc && !!cursor && !picking && !editing && !activeTool;

  const cursorOnToolbar = !!(cursor && barPos && toolbarSize.w > 0
    && cursor.x >= barPos.left - 6 && cursor.x <= barPos.left + toolbarSize.w + 6
    && cursor.y >= barPos.top - 6 && cursor.y <= barPos.top + toolbarSize.h + 6);

  const gx = cursor ? Math.round(monitorRef.current.x + cursor.x * dpr) : 0;
  const gy = cursor ? Math.round(monitorRef.current.y + cursor.y * dpr) : 0;

  return (
    <div
      style={{
        position: 'fixed',
        top: 0,
        left: 0,
        width: '100vw',
        height: '100vh',
        background: '#000',
        cursor: picking ? 'crosshair' : activeTool ? 'crosshair' : selDrag ? 'default' : selectedId ? 'move' : 'crosshair',
      }}
      onMouseDown={handleMouseDown}
      onMouseMove={handleMouseMove}
      onMouseUp={handleMouseUp}
      onMouseLeave={() => {
        setCursor(null);
        const c = loupeRef.current?.getContext('2d');
        c?.clearRect(0, 0, 10000, 10000);
      }}
      onDoubleClick={handleDoubleClick}
      onContextMenu={(e) => { e.preventDefault(); escapeAction(); }}
    >
      {/* 截图背景（物理像素图 1:1 铺满显示器逻辑尺寸；后台编码完成后淡入） */}
      {imageSrc && (
        <img
          ref={imgRef}
          src={imageSrc}
          style={{ position: 'absolute', top: 0, left: 0, width: '100%', height: '100%', objectFit: 'fill', opacity: framesReady ? 1 : 0, transition: 'opacity 120ms', pointerEvents: 'none' }}
          draggable={false}
          onLoad={(e) => {
            const img = e.currentTarget;
            invoke('snipaste_report_viewport', {
              payload: JSON.stringify({
                innerW: window.innerWidth,
                innerH: window.innerHeight,
                dpr: window.devicePixelRatio || 1,
                screenW: window.screen.width,
                screenH: window.screen.height,
                imgW: img.naturalWidth,
                imgH: img.naturalHeight,
                monitor: monitorRef.current,
              }),
            }).catch(() => {});
          }}
          onError={(e) => console.error('Image load error:', e)}
        />
      )}

      {/* 标注画布 */}
      <canvas
        ref={canvasRef}
        style={{ position: 'absolute', top: 0, left: 0, width: '100%', height: '100%', pointerEvents: 'none' }}
      />

      {/* 取色跟手放大镜层 */}
      {picking && (
        <canvas
          ref={loupeRef}
          style={{ position: 'absolute', top: 0, left: 0, width: '100%', height: '100%', pointerEvents: 'none' }}
        />
      )}

      {/* 十字准线 */}
      {showCrosshair && cursor && (
        <>
          <div style={{ position: 'absolute', left: cursor.x, top: 0, width: 1, height: '100%', background: 'rgba(0,0,0,0.45)', boxShadow: '0 0 1px rgba(255,255,255,0.55)', pointerEvents: 'none' }} />
          <div style={{ position: 'absolute', left: 0, top: cursor.y, width: '100%', height: 1, background: 'rgba(0,0,0,0.45)', boxShadow: '0 0 1px rgba(255,255,255,0.55)', pointerEvents: 'none' }} />
        </>
      )}

      {/* 光标坐标：落在工具栏上时让位，避免遮挡按钮 */}
      {showCrosshair && cursor && !cursorOnToolbar && (
        <div className="sn-tag" style={{
          left: Math.min(cursor.x + 14, window.innerWidth - 92),
          top: Math.min(cursor.y + 16, window.innerHeight - 30),
        }}>
          {gx}, {gy}
        </div>
      )}

      {/* 窗口自动检测高亮 */}
      {detectRect && !selection && !picking && detectRect.width > 0 && (
        <>
          <div style={{ position: 'absolute', left: detectRect.left, top: detectRect.top, width: detectRect.width, height: detectRect.height, border: '1.5px solid rgba(0, 200, 255, 0.95)', borderRadius: 2, background: 'rgba(0,200,255,0.08)', boxShadow: '0 0 0 1px rgba(0,0,0,0.25)', pointerEvents: 'none' }} />
          <div className="sn-tag" style={{
            left: Math.min(detectRect.left, window.innerWidth - 170),
            top: Math.max(8, detectRect.top - 26),
            color: '#7fe3ff',
          }}>
            单击选中窗口 · {Math.round(detectRect.width)} × {Math.round(detectRect.height)}
          </div>
        </>
      )}

      {/* 选区外的暗色遮罩 */}
      {rect && (
        <div
          style={{
            position: 'absolute', inset: 0, background: 'rgba(0,0,0,0.32)', pointerEvents: 'none',
            clipPath: `polygon(0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${rect.left}px ${rect.top}px, ${rect.left}px ${rect.top + rect.height}px, ${rect.left + rect.width}px ${rect.top + rect.height}px, ${rect.left + rect.width}px ${rect.top}px, ${rect.left}px ${rect.top}px)`
          }}
        />
      )}

      {/* 选区边框 + 手柄 + 尺寸 */}
      {rect && rect.width > 0 && rect.height > 0 && (
        <>
          <div style={{ position: 'absolute', left: rect.left, top: rect.top, width: rect.width, height: rect.height, border: '1px solid #0A84FF', boxShadow: '0 0 0 1px rgba(0,0,0,0.18)', pointerEvents: 'none' }} />
          {!isDragging && !activeTool && !picking && !isInstant && (
            <>
              {([
                ['nw', rect.left, rect.top], ['n', rect.left + rect.width / 2, rect.top], ['ne', rect.left + rect.width, rect.top],
                ['w', rect.left, rect.top + rect.height / 2], ['e', rect.left + rect.width, rect.top + rect.height / 2],
                ['sw', rect.left, rect.top + rect.height], ['s', rect.left + rect.width / 2, rect.top + rect.height], ['se', rect.left + rect.width, rect.top + rect.height],
              ] as [string, number, number][]).map(([id, x, y]) => (
                <div key={id} className="sn-handle" style={{ left: x - 5, top: y - 5 }} />
              ))}
            </>
          )}
          <div className="sn-tag" style={{
            left: Math.min(Math.max(8, rect.left + rect.width / 2 - 34), window.innerWidth - 84),
            top: rect.top >= 30 ? rect.top - 26 : rect.top + 8,
          }}>
            {Math.round(rect.width * dpr)} × {Math.round(rect.height * dpr)}
          </div>
        </>
      )}

      {/* 常驻放大镜（左下角） */}
      <canvas
        ref={magnifierRef}
        style={{
          position: 'absolute', left: 16, bottom: 16, width: 136, height: 176,
          pointerEvents: 'none', display: showMagnifier ? 'block' : 'none',
        }}
      />

      {/* 提示：图还没编码完 / 框选引导 */}
      {!imageSrc && (
        <div className="sn-badge" style={{ top: '50%', left: '50%', transform: 'translate(-50%, -50%)' }}>
          正在截取屏幕…
        </div>
      )}
      {imageSrc && !isDragging && !showToolbar && !selection && !activeTool && !isDrawing && !picking && !editing && (
        <div className="sn-badge" style={{ top: '50%', left: '50%', transform: 'translate(-50%, -50%)' }}>
          {isInstant
            ? '拖拽选择要识别的区域 · 单击选窗口 · ESC 取消'
            : isLongScreenshot
              ? '拖拽选择区域 · C 取色 · ESC 取消'
              : '拖拽选择区域 · 单击选窗口 · C 取色 · ,/. 历史 · ESC 取消'}
        </div>
      )}

      {/* 取色 / 标注提示 */}
      {picking && (
        <div className="sn-badge" style={{ top: 20, left: '50%', transform: 'translateX(-50%)' }}>
          单击复制颜色 · C / ESC 退出
        </div>
      )}
      {activeTool && !editing && (
        <div className="sn-badge" style={{ top: 20, left: '50%', transform: 'translateX(-50%)' }}>
          {TOOL_HINTS[activeTool]} · ESC 取消
        </div>
      )}

      {/* 轻提示 */}
      {toast && (
        <div className="sn-badge" style={{ bottom: 190, left: '50%', transform: 'translateX(-50%)', fontSize: 12.5 }}>
          {toast}
        </div>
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

      {/* 主工具栏 */}
      {showToolbar && rect && barPos && (
        <div
          ref={toolbarRef}
          className="sn-glass sn-bar"
          style={{ position: 'absolute', left: barPos.left, top: barPos.top }}
          onMouseDown={(e) => e.stopPropagation()}
          onDoubleClick={(e) => e.stopPropagation()}
          onContextMenu={(e) => e.stopPropagation()}
        >
          {toolOrder.map((t) => (
            <button
              key={t}
              className="sn-btn"
              data-active={activeTool === t}
              title={toolTitle[t]}
              onClick={() => {
                setActiveTool(activeTool === t ? null : t);
                setPicking(false);
              }}
            >
              {toolIcon[t]}
            </button>
          ))}

          <div className="sn-div" />

          <div style={{ position: 'relative', display: 'flex', alignItems: 'center' }}>
            <button
              className="sn-swatch"
              title="标注颜色"
              style={{ background: annotationColor }}
              onClick={() => { setShowColorPicker(v => !v); setShowStylePanel(false); }}
            />
            {showColorPicker && (
              <div
                className="sn-pop sn-glass"
                style={barPos.above || barPos.top < 90 ? { left: 0, top: 'calc(100% + 10px)' } : { left: 0, bottom: 'calc(100% + 10px)' }}
                onMouseDown={(e) => e.stopPropagation()}
              >
                {COLORS.map((color) => (
                  <button
                    key={color}
                    className="sn-swatch"
                    style={{ width: 22, height: 22, background: color, boxShadow: annotationColor === color ? '0 0 0 2px #007AFF' : undefined }}
                    onClick={() => { setAnnotationColor(color); setShowColorPicker(false); }}
                  />
                ))}
              </div>
            )}
          </div>

          <button
            className="sn-btn"
            data-active={showStylePanel}
            title="线宽与字体样式"
            onClick={() => { setShowStylePanel(v => !v); setShowColorPicker(false); }}
          >
            <IconStyle size={16} />
          </button>
          {showStylePanel && (
            <StylePanel style={barPos.above || barPos.top < 160 ? { left: 0, top: 'calc(100% + 10px)' } : { left: 0, bottom: 'calc(100% + 10px)' }} />
          )}

          <div className="sn-div" />

          <button className="sn-btn" title="撤销 (Ctrl+Z)" disabled={annotations.length === 0} onClick={undoAnnotation}>
            <IconUndo size={16} />
          </button>
          <button className="sn-btn" title="重做 (Ctrl+Shift+Z)" disabled={undoneAnnotations.length === 0} onClick={redoAnnotation}>
            <IconRedo size={16} />
          </button>

          <div className="sn-div" />

          <button className="sn-btn" title="保存到桌面" onClick={handleSave}><IconSave size={16} /></button>
          <button className="sn-btn" title="复制图片" onClick={handleCopy}><IconCopy size={16} /></button>
          <button className="sn-btn" title="贴图（钉在屏幕上）" onClick={handlePin}><IconPin size={16} /></button>

          <button className="sn-primary" title="识别选中区域" onClick={handleOCR}>
            <IconScanText size={14} /> 识别
          </button>
          <button className="sn-btn" title="取消 (Esc)" onClick={handleCancel}><IconX size={16} /></button>
        </div>
      )}

      {/* 长截图继续按钮 */}
      {isLongScreenshot && showToolbar && (
        <div style={{ position: 'absolute', bottom: 40, left: '50%', transform: 'translateX(-50%)', display: 'flex', gap: 8 }}>
          <button className="sn-primary" style={{ height: 36, padding: '0 18px', fontSize: 13 }} onClick={handleContinueLongScreenshot}>
            继续截图
          </button>
          <button className="sn-primary" style={{ height: 36, padding: '0 18px', fontSize: 13, background: '#34C759', boxShadow: '0 1px 3px rgba(52,199,89,.35)' }} onClick={handleFinishLongScreenshot}>
            完成拼接
          </button>
        </div>
      )}
    </div>
  );
}
