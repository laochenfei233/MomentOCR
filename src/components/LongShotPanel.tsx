import { useState, useEffect, useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

interface ScrollPreviewData {
  path: string;
  width: number;
  height: number;
  frames: number;
  base64: string;
}

type Feedback = { ok: boolean; msg: string } | null;

/// 主窗口「长截图」页：发起滚动拼接 + 拼接结果回显与四操作（保存/复制/贴图/识别）
export default function LongShotPanel() {
  const [data, setData] = useState<ScrollPreviewData | null>(null);
  const [zoomMode, setZoomMode] = useState<'fit' | 'actual'>('fit');
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<Feedback>(null);

  const refresh = useCallback(async () => {
    try {
      setData(await invoke<ScrollPreviewData>('scroll_preview_get_result'));
    } catch {
      setData(null);
    }
  }, []);

  // 拼接完成（Rust 侧还原主窗口后广播）与窗口恢复可见时刷新
  useEffect(() => {
    refresh();
    const onVisible = () => {
      if (document.visibilityState === 'visible') refresh();
    };
    document.addEventListener('visibilitychange', onVisible);
    const unlisten = listen('scroll-capture-finished', () => refresh());
    return () => {
      document.removeEventListener('visibilitychange', onVisible);
      unlisten.then((fn) => fn());
    };
  }, [refresh]);

  const showFeedback = (ok: boolean, msg: string) => {
    setFeedback({ ok, msg });
    window.setTimeout(() => {
      setFeedback((curr) => (curr?.msg === msg ? null : curr));
    }, 2400);
  };

  const startCapture = async () => {
    try {
      await invoke('start_snipaste');
    } catch (err) {
      showFeedback(false, `截图启动失败：${err}`);
    }
  };

  const runAction = async (label: string, fn: () => Promise<void>, doneMsg: string | null) => {
    if (busy || !data) return;
    setBusy(true);
    try {
      await fn();
      if (doneMsg) showFeedback(true, doneMsg);
    } catch (err) {
      showFeedback(false, `${label}失败：${err}`);
    } finally {
      setBusy(false);
    }
  };

  const handleSave = () => runAction('保存', async () => { await invoke('scroll_preview_save'); }, '已保存到桌面');
  const handleCopy = () => runAction('复制', async () => { await invoke('scroll_preview_copy'); }, '已复制到剪贴板');
  const handlePin = () => runAction('贴图', async () => { await invoke('scroll_preview_pin'); }, null);
  const handleOcr = () => runAction('识别', async () => { await invoke('scroll_preview_ocr'); }, '正在识别…');
  const handleClear = () => runAction('清除', async () => { await invoke('scroll_preview_close'); }, null);

  const actionBtn = (label: string, onClick: () => void, color = '#007AFF') => (
    <button
      onClick={onClick}
      disabled={busy || !data}
      style={{
        border: '0.5px solid var(--system-gray4)',
        background: 'var(--system-bg)',
        color,
        fontSize: 12,
        padding: '3px 10px',
        borderRadius: 6,
        cursor: busy || !data ? 'default' : 'pointer',
        opacity: busy || !data ? 0.5 : 1,
      }}
    >
      {label}
    </button>
  );

  const dpr = window.devicePixelRatio || 1;
  const actualCssWidth = data ? Math.round(data.width / dpr) : undefined;

  return (
    <div style={{ borderBottom: '0.5px solid var(--system-gray5)', background: 'var(--system-bg)', padding: 12 }}>
      <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
        <button onClick={startCapture} className="screenshot-btn">
          开始长截图
        </button>
        <span style={{ fontSize: 11, color: 'var(--system-gray)' }}>
          框选区域后点击工具栏中的长截图图标，支持手动滚动与一键自动滚动
        </span>
      </div>

      <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginTop: 10 }}>
        <span style={{ fontSize: 12, color: 'var(--system-gray)', fontWeight: 500 }}>拼接结果</span>
        {data && (
          <>
            <span style={{ fontSize: 11, color: 'var(--system-gray)', fontVariantNumeric: 'tabular-nums' }}>
              {data.width} × {data.height} px · {data.frames} 帧
            </span>
            <div style={{ display: 'inline-flex', background: 'rgba(0,0,0,0.06)', borderRadius: 6, padding: 2, gap: 2 }}>
              {(['fit', 'actual'] as const).map((m) => (
                <button
                  key={m}
                  onClick={() => setZoomMode(m)}
                  style={{
                    border: 0,
                    borderRadius: 4,
                    padding: '2px 8px',
                    fontSize: 11,
                    cursor: 'pointer',
                    background: zoomMode === m ? '#fff' : 'transparent',
                    color: zoomMode === m ? '#1c1c1e' : '#6e6e73',
                    boxShadow: zoomMode === m ? '0 1px 2px rgba(0,0,0,0.08)' : undefined,
                  }}
                >
                  {m === 'fit' ? '适应宽度' : '100%'}
                </button>
              ))}
            </div>
            <div style={{ display: 'flex', gap: 6, marginLeft: 'auto' }}>
              {actionBtn('保存', handleSave)}
              {actionBtn('复制', handleCopy)}
              {actionBtn('贴图', handlePin)}
              {actionBtn('识别', handleOcr)}
              {actionBtn('清除', handleClear, '#FF3B30')}
            </div>
          </>
        )}
      </div>

      {feedback && (
        <div style={{ marginTop: 8, fontSize: 11.5, color: feedback.ok ? '#34C759' : '#FF3B30' }}>
          {feedback.ok ? '✓ ' : '⚠ '}
          {feedback.msg}
        </div>
      )}

      {data ? (
        <div
          style={{
            marginTop: 8,
            maxHeight: 320,
            overflow: 'auto',
            borderRadius: 8,
            border: '0.5px solid var(--system-gray5)',
            background: '#f7f8fb',
            padding: 10,
          }}
        >
          <img
            src={`data:image/png;base64,${data.base64}`}
            alt="长截图拼接结果"
            draggable={false}
            style={
              zoomMode === 'fit'
                ? {
                    maxWidth: '100%',
                    width: 'auto',
                    height: 'auto',
                    display: 'block',
                    margin: '0 auto',
                    background: '#fff',
                    borderRadius: 4,
                    boxShadow: '0 1px 4px rgba(0,0,0,0.12)',
                  }
                : {
                    width: actualCssWidth,
                    maxWidth: 'none',
                    height: 'auto',
                    display: 'block',
                    margin: '0 auto',
                    background: '#fff',
                    borderRadius: 4,
                    boxShadow: '0 1px 4px rgba(0,0,0,0.12)',
                  }
            }
          />
        </div>
      ) : (
        <div style={{ marginTop: 8, fontSize: 11, color: 'var(--system-gray)' }}>
          还没有长截图 · 点击「开始长截图」框选区域后开始滚动拼接
        </div>
      )}
    </div>
  );
}
