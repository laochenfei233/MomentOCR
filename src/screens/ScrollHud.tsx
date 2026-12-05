import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { IconCopy, IconPause, IconPin, IconPlay, IconSave, IconScanText } from '../lib/icons';

interface ScrollStateSnapshot {
  active: boolean;
  mode: 'manual' | 'auto' | 'bottom' | 'max_height';
  autoSupported: boolean;
  frames: number;
  width: number;
  height: number;
  note: string | null;
  previewVersion: number;
}

const MODE_LABEL: Record<ScrollStateSnapshot['mode'], string> = {
  manual: '手动滚动中',
  auto: '自动滚动中',
  bottom: '已到底部',
  max_height: '已达上限',
};

/// 长截图侧边悬浮面板：实时缩略预览（自动滚到最新接缝）+ 四个功能按钮
/// （保存/复制/贴图/识别，点击即结束拼接并执行），Enter 切自动滚动，Esc 取消。
/// 位置由 Rust 侧按选区空间自动切换：右 → 左 → 下 → 上 → 右下角兜底。
export default function ScrollHud() {
  const [state, setState] = useState<ScrollStateSnapshot>({
    active: true,
    mode: 'manual',
    autoSupported: true,
    frames: 1,
    width: 0,
    height: 0,
    note: null,
    previewVersion: 0,
  });
  const [previewSrc, setPreviewSrc] = useState<string>('');
  const [localError, setLocalError] = useState<string | null>(null);
  const lastPreviewVerRef = useRef<number>(-1);
  const receivedEventRef = useRef<boolean>(false);
  const previewBoxRef = useRef<HTMLDivElement>(null);

  const scrollPreviewToBottom = useCallback(() => {
    const box = previewBoxRef.current;
    if (!box) return;
    box.scrollTop = box.scrollHeight;
  }, []);

  const fetchPreviewIfNeeded = useCallback((version: number) => {
    if (version <= 0 || version <= lastPreviewVerRef.current) return;
    lastPreviewVerRef.current = version;
    invoke<string | null>('scroll_capture_preview_image')
      .then((b64) => {
        if (b64) setPreviewSrc(`data:image/jpeg;base64,${b64}`);
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';

    invoke<ScrollStateSnapshot>('scroll_capture_get_state')
      .then((snap) => {
        // 若实时事件已先一步到达，别用较旧的挂载快照倒灌覆盖
        if (snap.active && !receivedEventRef.current) {
          setState(snap);
          fetchPreviewIfNeeded(snap.previewVersion);
        }
      })
      .catch(() => {});

    const unlisten = listen<ScrollStateSnapshot>('scroll-capture-progress', (e) => {
      if (!e.payload.active) return;
      receivedEventRef.current = true;
      setState(e.payload);
      setLocalError(null);
      fetchPreviewIfNeeded(e.payload.previewVersion);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, [fetchPreviewIfNeeded]);

  // 新拼接出内容时，把缩略预览自动滚到最底部以便确认接缝
  useEffect(() => {
    scrollPreviewToBottom();
  }, [previewSrc, scrollPreviewToBottom]);

  const handleToggleAuto = useCallback(async () => {
    if (!state.autoSupported || state.mode === 'max_height') return;
    const nextEnabled = state.mode !== 'auto';
    setLocalError(null);
    try {
      await invoke('scroll_capture_set_auto', { enabled: nextEnabled });
    } catch (err) {
      setLocalError(String(err));
    }
  }, [state.autoSupported, state.mode]);

  const finishAction = useCallback(async (kind: 'save' | 'copy' | 'pin' | 'ocr') => {
    try {
      await invoke(`scroll_capture_finish_${kind}`);
    } catch (err) {
      setLocalError(String(err));
    }
  }, []);

  const handleCancel = useCallback(async () => {
    try {
      await invoke('scroll_capture_cancel');
    } catch {
      /* 窗口随即销毁，失败无需处理 */
    }
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        void handleCancel();
      } else if (e.key === 'Enter') {
        e.preventDefault();
        void handleToggleAuto();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [handleCancel, handleToggleAuto]);

  const isAuto = state.mode === 'auto';
  const tip = localError ?? state.note;

  const actionBtn = (title: string, onClick: () => void, icon: React.ReactNode, color?: string) => (
    <button
      type="button"
      className="sn-btn"
      title={title}
      onClick={onClick}
      style={color ? { color } : undefined}
    >
      {icon}
    </button>
  );

  return (
    <div
      className="sn-glass"
      style={{
        width: '100vw',
        height: '100vh',
        display: 'flex',
        flexDirection: 'column',
        overflow: 'hidden',
        padding: 10,
        gap: 8,
      }}
    >
      {/* 状态行 */}
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 6,
          borderBottom: '1px solid rgba(0,0,0,0.06)',
          paddingBottom: 4,
        }}
      >
        <span style={{ fontSize: 12, fontWeight: 600, color: isAuto ? '#34C759' : '#1c1c1e', whiteSpace: 'nowrap' }}>
          {MODE_LABEL[state.mode]}
        </span>
        <span style={{ fontSize: 11, color: '#6e6e73', fontVariantNumeric: 'tabular-nums', whiteSpace: 'nowrap' }}>
          {state.frames} 帧 · {state.width}×{state.height}
        </span>
      </div>

      {/* 状态/异常轻提示与快捷键提示 */}
      <div style={{ fontSize: 11, lineHeight: 1.3, color: '#6e6e73', minHeight: 14 }}>
        {tip ? (
          <span style={{ color: localError ? '#FF3B30' : '#9a5b00' }}>{tip}</span>
        ) : (
          <span>{isAuto ? '移开鼠标或点暂停可随时停止' : 'Enter 自动滚动 · Esc 取消'}</span>
        )}
      </div>

      {/* 实时缩略预览区 */}
      <div
        ref={previewBoxRef}
        style={{
          flex: 1,
          minHeight: 0,
          overflowY: 'auto',
          overflowX: 'hidden',
          borderRadius: 8,
          background: 'rgba(0, 0, 0, 0.045)',
          border: '1px solid rgba(0, 0, 0, 0.06)',
          padding: 6,
        }}
      >
        {previewSrc ? (
          <img
            src={previewSrc}
            alt="长截图实时预览"
            draggable={false}
            onLoad={scrollPreviewToBottom}
            style={{
              width: '100%',
              height: 'auto',
              display: 'block',
              borderRadius: 4,
              boxShadow: '0 1px 3px rgba(0,0,0,0.12)',
            }}
          />
        ) : (
          <div
            style={{
              height: '100%',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
              fontSize: 11.5,
              color: '#8e8e93',
            }}
          >
            正在生成预览…
          </div>
        )}
      </div>

      {/* 功能按钮行：四功能 + 自动滚动开关 */}
      <div style={{ display: 'flex', alignItems: 'center', gap: 2 }}>
        {actionBtn('保存长截图到桌面', () => void finishAction('save'), <IconSave size={16} />)}
        {actionBtn('复制长截图', () => void finishAction('copy'), <IconCopy size={16} />)}
        {actionBtn('长截图贴到屏幕', () => void finishAction('pin'), <IconPin size={16} />)}
        {actionBtn('识别长截图文字', () => void finishAction('ocr'), <IconScanText size={16} />)}
        <div style={{ flex: 1 }} />
        {state.autoSupported &&
          actionBtn(
            isAuto ? '暂停自动滚动（Enter）' : '自动滚动（Enter）',
            () => void handleToggleAuto(),
            isAuto ? <IconPause size={16} /> : <IconPlay size={16} />,
            isAuto ? '#34C759' : undefined,
          )}
      </div>
    </div>
  );
}
