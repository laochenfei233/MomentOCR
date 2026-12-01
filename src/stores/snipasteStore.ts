import { create } from 'zustand';

export type AnnotationType = 'pen' | 'line' | 'arrow' | 'rectangle' | 'ellipse' | 'text' | 'mosaic' | 'highlighter' | 'blur';

/// 文字标注可选字体族（映射见 lib/annotations.ts 的 FONT_STACKS）
export type FontFamily = 'sans' | 'serif' | 'mono';

export interface Point {
  x: number;
  y: number;
}

export interface Annotation {
  id: string;
  type: AnnotationType;
  x: number;
  y: number;
  width?: number;
  height?: number;
  endX?: number;
  endY?: number;
  text?: string;
  color: string;
  strokeWidth?: number;
  opacity?: number;  // 透明度 0-1
  points?: Point[];  // 用于画笔和荧光笔的路径点
  // 文字标注的字形（缺省时按 16px 系统无衬线渲染）
  fontSize?: number;
  fontFamily?: FontFamily;
  bold?: boolean;
  italic?: boolean;
}

export interface PinState {
  id: string;
  imageData: string;
  x: number;
  y: number;
  width: number;
  height: number;
  scale: number;
}

/// 与 Rust snipaste::PinData 对应（贴图窗口启动时按 label 取回）
export interface PinData {
  image_data: string;
  x: number;
  y: number;
  width: number;
  height: number;
  visible: boolean;
}

interface SnipasteState {
  // 截图状态
  isCapturing: boolean;
  screenshotPath: string | null;

  // 长截图状态
  isLongScreenshot: boolean;
  longScreenshotPaths: string[];
  currentStitchedPath: string | null;

  // 标注状态
  activeTool: AnnotationType | null;
  annotations: Annotation[];
  undoneAnnotations: Annotation[];  // 用于重做
  annotationColor: string;
  strokeWidth: number;
  opacity: number;
  fontSize: number;
  fontFamily: FontFamily;
  bold: boolean;
  italic: boolean;

  // 贴图管理
  pins: PinState[];

  // Actions
  setCapturing: (isCapturing: boolean) => void;
  setScreenshotPath: (path: string | null) => void;
  setLongScreenshot: (isLong: boolean) => void;
  addLongScreenshotPath: (path: string) => void;
  clearLongScreenshotPaths: () => void;
  setCurrentStitchedPath: (path: string | null) => void;
  setActiveTool: (tool: AnnotationType | null) => void;
  setAnnotationColor: (color: string) => void;
  setStrokeWidth: (width: number) => void;
  setOpacity: (opacity: number) => void;
  setFontSize: (size: number) => void;
  setFontFamily: (family: FontFamily) => void;
  setBold: (bold: boolean) => void;
  setItalic: (italic: boolean) => void;
  addAnnotation: (annotation: Annotation) => void;
  updateAnnotation: (id: string, updates: Partial<Annotation>) => void;
  removeAnnotation: (id: string) => void;
  undoAnnotation: () => void;
  redoAnnotation: () => void;
  clearAnnotations: () => void;
  addPin: (pin: PinState) => void;
  removePin: (id: string) => void;
  updatePin: (id: string, updates: Partial<PinState>) => void;
  clearPins: () => void;
}

export const useSnipasteStore = create<SnipasteState>((set) => ({
  // 初始状态
  isCapturing: false,
  screenshotPath: null,
  isLongScreenshot: false,
  longScreenshotPaths: [],
  currentStitchedPath: null,
  activeTool: null,
  annotations: [],
  undoneAnnotations: [],
  annotationColor: '#FF3B30',
  strokeWidth: 3,
  opacity: 1,
  fontSize: 16,
  fontFamily: 'sans',
  bold: false,
  italic: false,
  pins: [],

  // Actions
  setCapturing: (isCapturing) => set({ isCapturing }),
  setScreenshotPath: (path) => set({ screenshotPath: path }),
  setLongScreenshot: (isLong) => set({ isLongScreenshot: isLong }),
  addLongScreenshotPath: (path) => set((state) => ({
    longScreenshotPaths: [...state.longScreenshotPaths, path]
  })),
  clearLongScreenshotPaths: () => set({ longScreenshotPaths: [] }),
  setCurrentStitchedPath: (path) => set({ currentStitchedPath: path }),
  setActiveTool: (tool) => set({ activeTool: tool }),
  setAnnotationColor: (color) => set({ annotationColor: color }),
  setStrokeWidth: (width) => set({ strokeWidth: width }),
  setOpacity: (opacity) => set({ opacity }),
  setFontSize: (fontSize) => set({ fontSize }),
  setFontFamily: (fontFamily) => set({ fontFamily }),
  setBold: (bold) => set({ bold }),
  setItalic: (italic) => set({ italic }),
  addAnnotation: (annotation) => set((state) => ({
    annotations: [...state.annotations, annotation],
    undoneAnnotations: [],  // 新标注后清空重做历史
  })),
  updateAnnotation: (id, updates) => set((state) => ({
    annotations: state.annotations.map(a => a.id === id ? { ...a, ...updates } : a)
  })),
  removeAnnotation: (id) => set((state) => ({
    annotations: state.annotations.filter(a => a.id !== id)
  })),
  undoAnnotation: () => set((state) => {
    if (state.annotations.length === 0) return state;
    const lastAnnotation = state.annotations[state.annotations.length - 1];
    return {
      annotations: state.annotations.slice(0, -1),
      undoneAnnotations: [...state.undoneAnnotations, lastAnnotation],
    };
  }),
  redoAnnotation: () => set((state) => {
    if (state.undoneAnnotations.length === 0) return state;
    const lastUndone = state.undoneAnnotations[state.undoneAnnotations.length - 1];
    return {
      annotations: [...state.annotations, lastUndone],
      undoneAnnotations: state.undoneAnnotations.slice(0, -1),
    };
  }),
  clearAnnotations: () => set({ annotations: [], undoneAnnotations: [] }),
  addPin: (pin) => set((state) => ({
    pins: [...state.pins, pin]
  })),
  removePin: (id) => set((state) => ({
    pins: state.pins.filter(p => p.id !== id)
  })),
  updatePin: (id, updates) => set((state) => ({
    pins: state.pins.map(p => p.id === id ? { ...p, ...updates } : p)
  })),
  clearPins: () => set({ pins: [] }),
}));
