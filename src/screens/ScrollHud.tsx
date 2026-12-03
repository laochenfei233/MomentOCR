import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { IconCheck, IconPause, IconPlay, IconX } from '../lib/icons';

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

const MODE_LABEL: Record<ScrollStateSnapshot['mode'], { text: string; color: string }> = {
  manual: { text: '手动滚动中', color: '#007AFF' },
  auto: { text: '自动滚动中', color: '#34C759' },
  bottom: { text: '已滚动到底部', color: '#FF9500' },
  max_height: { text: '已达最大高度', color: '#FF9500' },
};

/// 长截图浮动控制条 + 实时缩略预览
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
  const [busy, setBusy] = useState(false);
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

  // 每次新拼接出内容时，把缩略预览自动滚到最底部以便确认接缝
  useEffect(() => {
    scrollPreviewToBottom();
  }, [previewSrc, scrollPreviewToBottom]);

  const handleToggleAuto = useCallback(async () => {
    if (busy || !state.autoSupported || state.mode === 'max_height') return;
    const nextEnabled = state.mode !== 'auto';
    setLocalError(null);
    try {
      await invoke('scroll_capture_set_auto', { enabled: nextEnabled });
    } catch (err) {
      setLocalError(String(err));
    }
  }, [busy, state.autoSupported, state.mode]);

  const handleFinish = useCallback(async () => {
    if (busy) return;
    setBusy(true);
    setLocalError(null);
    try {
      await invoke<string>('scroll_capture_finish');
    } catch (err) {
      setLocalError(String(err));
      setBusy(false);
    }
  }, [busy]);

  const handleCancel = useCallback(async () => {
    if (busy) return;
    setBusy(true);
    try {
      await invoke('scroll_capture_cancel');
    } catch {
      setBusy(false);
    }
  }, [busy]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        void handleCancel();
      } else if (e.key === 'Enter') {
        e.preventDefault();
        void handleFinish();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [handleCancel, handleFinish]);

  const startDrag = useCallback((e: React.MouseEvent) => {
    if (e.button !== 0) return;
    void invoke('scroll_hud_start_drag').catch(() => {});
  }, []);

  const badge = MODE_LABEL[state.mode] ?? MODE_LABEL.manual;
  const tip = localError ?? state.note;
  const isAuto = state.mode === 'auto';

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
      {/* 顶部拖拽区 + 状态/尺寸 */}
      <div
        onMouseDown={startDrag}
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          cursor: 'grab',
          padding: '2px 2px 4px',
          borderBottom: '1px solid rgba(0,0,0,0.06)',
        }}
        title="按住拖动控制条"
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 6, minWidth: 0 }}>
          <span
            style={{
              width: 8,
              height: 8,
              borderRadius: '50%',
              background: badge.color,
              boxShadow: isAuto ? `0 0 0 3px rgba(52, 199, 89, 0.22)` : undefined,
              flexShrink: 0,
            }}
          />
          <span style={{ fontSize: 12.5, fontWeight: 600, color: '#1c1c1e', whiteSpace: 'nowrap' }}>
            {badge.text}
          </span>
        </div>
        <span
          style={{
            fontSize: 11,
            color: '#6e6e73',
            fontVariantNumeric: 'tabular-nums',
            whiteSpace: 'nowrap',
          }}
        >
          {state.frames} 帧 · {state.width}×{state.height}
        </span>
      </div>

      {/* 状态/异常轻提示 */}
      {tip ? (
        <div
          style={{
            fontSize: 11,
            lineHeight: 1.35,
            color: localError ? '#d93025' : '#9a5b00',
            background: localError ? 'rgba(255,59,48,0.1)' : 'rgba(255,149,0,0.12)',
            borderRadius: 7,
            padding: '5px 8px',
          }}
        >
          {tip}
        </div>
      ) : (
        <div style={{ fontSize: 11, color: '#6e6e73', lineHeight: 1.3 }}>
          {isAuto
            ? '移开鼠标或点暂停可随时停止'
            : '直接滚动目标窗口即可拼接，或点自动滚动'}
        </div>
      )}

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

      {/* 底部控制按钮 */}
      <div
        onMouseDown={(e) => e.stopPropagation()}
        style={{ display: 'flex', alignItems: 'center', gap: 6 }}
      >
        <button
          type="button"
          className="sn-btn"
          disabled={busy || !state.autoSupported || state.mode === 'max_height'}
          data-active={isAuto}
          title={
            !state.autoSupported
              ? '当前平台仅支持手动滚动'
              : isAuto
                ? '暂停自动滚动'
                : '自动向下滚动拼接'
          }
          onClick={handleToggleAuto}
          style={{
            flex: 1,
            width: 'auto',
            height: 30,
            padding: '0 8px',
            gap: 5,
            fontSize: 12,
            fontWeight: 500,
            background: isAuto ? '#34C759' : 'rgba(0, 0, 0, 0.055)',
            color: isAuto ? '#fff' : '#1c1c1e',
          }}
        >
          {isAuto ? <IconPause size={13} /> : <IconPlay size={13} />}
          <span>{isAuto ? '暂停' : '自动滚动'}</span>
        </button>

        <button
          type="button"
          className="sn-primary"
          disabled={busy}
          title="完成拼接并预览 (Enter)"
          onClick={handleFinish}
          style={{ height: 30, padding: '0 12px' }}
        >
          <IconCheck size={14} />
          <span>{busy ? '拼接中' : '完成'}</span>
        </button>

        <button
          type="button"
          className="sn-btn"
          disabled={busy}
          title="取消长截图 (Esc)"
          onClick={handleCancel}
        >
          <IconX size={15} />
        </button>
      </div>
    </div>
  );
}
