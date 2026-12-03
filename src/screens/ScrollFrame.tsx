import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

interface ScrollStateSnapshot {
  active: boolean;
  mode: 'manual' | 'auto' | 'bottom' | 'max_height';
  borderInsets: [number, number, number, number];
  scale: number;
}

const BORDER_COLOR: Record<ScrollStateSnapshot['mode'], string> = {
  manual: '#007AFF',
  auto: '#34C759',
  bottom: '#FF9500',
  max_height: '#FF9500',
};

/// 透明鼠标穿透选区外框：仅在选区外侧 [top, right, bottom, left] 外扩像素内描边，
/// 选区内部保持 100% 透明，避免边框被拍进长截图。
export default function ScrollFrame() {
  const [state, setState] = useState<ScrollStateSnapshot>({
    active: true,
    mode: 'manual',
    borderInsets: [0, 0, 0, 0],
    scale: window.devicePixelRatio || 1,
  });

  useEffect(() => {
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';

    invoke<ScrollStateSnapshot>('scroll_capture_get_state')
      .then((snap) => {
        if (snap.active) setState(snap);
      })
      .catch(() => {});

    const unlisten = listen<ScrollStateSnapshot>('scroll-capture-progress', (e) => {
      if (e.payload.active) setState(e.payload);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  const dpr = window.devicePixelRatio || state.scale || 1;
  const [top, right, bottom, left] = state.borderInsets;
  const color = BORDER_COLOR[state.mode] ?? '#007AFF';

  return (
    <div
      style={{
        position: 'fixed',
        inset: 0,
        background: 'transparent',
        pointerEvents: 'none',
        boxSizing: 'border-box',
        borderStyle: 'solid',
        borderColor: color,
        borderTopWidth: top / dpr,
        borderRightWidth: right / dpr,
        borderBottomWidth: bottom / dpr,
        borderLeftWidth: left / dpr,
      }}
    />
  );
}
