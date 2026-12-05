import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { IconCopy, IconPause, IconPin, IconPlay, IconSave, IconScanText } from '../lib/icons';

const MODE_LABEL: Record<ScrollStateSnapshot['mode'], string> = {
  manual: '手动滚动中',
  auto: '自动滚动中',
  bottom: '已到底部',
  max_height: '已达上限',
};

interface ScrollStateSnapshot {
  active: boolean;
  mode: 'manual' | 'auto' | 'bottom' | 'max_height';
  autoSupported: boolean;
  frames: number;
  width: number;
  height: number;
  note: string | null;
}

/// 长截图悬浮工具条：与截图工具条同款玻璃样式，贴在选区下方。
/// 仅四个功能（保存/复制/贴图/识别，点击即结束拼接并执行），Enter 切自动滚动，Esc 取消。
export default function ScrollHud() {
  const [state, setState] = useState<ScrollStateSnapshot>({
    active: true,
    mode: 'manual',
    autoSupported: true,
    frames: 1,
    width: 0,
    height: 0,
    note: null,
  });
  const [localError, setLocalError] = useState<string | null>(null);

  useEffect(() => {
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';

    invoke<ScrollStateSnapshot>('scroll_capture_get_state')
      .then((snap) => {
        if (snap.active) setState(snap);
      })
      .catch(() => {});

    const unlisten = listen<ScrollStateSnapshot>('scroll-capture-progress', (e) => {
      if (!e.payload.active) return;
      setState(e.payload);
      setLocalError(null);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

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
  const statusText = `${MODE_LABEL[state.mode]} · ${state.frames} 帧 · ${state.width}×${state.height}`;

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
    <div className="sn-glass sn-bar" style={{ width: '100vw', height: '100vh' }}>
      <span
        style={{
          fontSize: 11,
          color: isAuto ? '#34C759' : '#6e6e73',
          fontVariantNumeric: 'tabular-nums',
          whiteSpace: 'nowrap',
          maxWidth: 128,
          overflow: 'hidden',
          textOverflow: 'ellipsis',
        }}
        title={tip ?? statusText}
      >
        {isAuto ? `${state.frames} 帧 · 自动` : statusText}
      </span>

      <div className="sn-div" />

      {actionBtn('保存长截图到桌面', () => void finishAction('save'), <IconSave size={16} />)}
      {actionBtn('复制长截图', () => void finishAction('copy'), <IconCopy size={16} />)}
      {actionBtn('长截图贴到屏幕', () => void finishAction('pin'), <IconPin size={16} />)}
      {actionBtn('识别长截图文字', () => void finishAction('ocr'), <IconScanText size={16} />)}

      {state.autoSupported && (
        <>
          <div className="sn-div" />
          {actionBtn(
            isAuto ? '暂停自动滚动（Enter）' : '自动滚动（Enter）',
            () => void handleToggleAuto(),
            isAuto ? <IconPause size={16} /> : <IconPlay size={16} />,
            isAuto ? '#34C759' : undefined,
          )}
        </>
      )}

      {tip && (
        <span
          style={{
            position: 'fixed',
            top: -32,
            left: 0,
            right: 0,
            textAlign: 'center',
            fontSize: 11,
            color: localError ? '#FF3B30' : '#9a5b00',
            background: localError ? 'rgba(255,59,48,0.1)' : 'rgba(255,149,0,0.12)',
            borderRadius: 7,
            padding: '3px 8px',
            whiteSpace: 'nowrap',
          }}
        >
          {tip}
        </span>
      )}
    </div>
  );
}
