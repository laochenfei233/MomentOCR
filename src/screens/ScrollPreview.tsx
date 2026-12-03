import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { IconCopy, IconPin, IconSave, IconScanText, IconX } from '../lib/icons';

interface ScrollPreviewData {
  path: string;
  width: number;
  height: number;
  frames: number;
  base64: string;
}

/// 独立长图预览窗：完整滚动查看拼接结果，再选保存 / 复制 / 贴图 / 识别 / 关闭
export default function ScrollPreview() {
  const [data, setData] = useState<ScrollPreviewData | null>(null);
  const [zoomMode, setZoomMode] = useState<'fit' | 'actual'>('fit');
  const [busy, setBusy] = useState(false);
  const [toast, setToast] = useState<{ text: string; isError?: boolean } | null>(null);

  const showToast = useCallback((text: string, isError = false) => {
    setToast({ text, isError });
    window.setTimeout(() => {
      setToast((curr) => (curr?.text === text ? null : curr));
    }, 2400);
  }, []);

  useEffect(() => {
    invoke<ScrollPreviewData>('scroll_preview_get_result')
      .then((res) => setData(res))
      .catch((err) => showToast(`加载长图失败：${err}`, true));
  }, [showToast]);

  const handleClose = useCallback(async () => {
    try {
      await invoke('scroll_preview_close');
    } catch {
      window.close();
    }
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        void handleClose();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [handleClose]);

  const handleSave = useCallback(async () => {
    if (busy || !data) return;
    setBusy(true);
    try {
      await invoke<string>('scroll_preview_save');
      showToast('已保存到桌面');
    } catch (err) {
      showToast(`保存失败：${err}`, true);
    } finally {
      setBusy(false);
    }
  }, [busy, data, showToast]);

  const handleCopy = useCallback(async () => {
    if (busy || !data) return;
    setBusy(true);
    try {
      await invoke('scroll_preview_copy');
      showToast('已复制到剪贴板');
    } catch (err) {
      showToast(`复制失败：${err}`, true);
    } finally {
      setBusy(false);
    }
  }, [busy, data, showToast]);

  const handlePin = useCallback(async () => {
    if (busy || !data) return;
    setBusy(true);
    try {
      await invoke('scroll_preview_pin');
    } catch (err) {
      showToast(`贴图失败：${err}`, true);
      setBusy(false);
    }
  }, [busy, data, showToast]);

  const handleOcr = useCallback(async () => {
    if (busy || !data) return;
    setBusy(true);
    try {
      await invoke('scroll_preview_ocr');
    } catch (err) {
      showToast(`启动识别失败：${err}`, true);
      setBusy(false);
    }
  }, [busy, data, showToast]);

  const dpr = window.devicePixelRatio || 1;
  const actualCssWidth = data ? Math.round(data.width / dpr) : undefined;

  return (
    <div
      style={{
        display: 'flex',
        flexDirection: 'column',
        width: '100vw',
        height: '100vh',
        background: '#f2f2f7',
        position: 'relative',
      }}
    >
      {/* 顶部工具栏 */}
      <header
        style={{
          height: 48,
          flexShrink: 0,
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          padding: '0 14px',
          background: 'rgba(255, 255, 255, 0.92)',
          borderBottom: '1px solid rgba(0, 0, 0, 0.08)',
          gap: 10,
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0 }}>
          <span
            style={{
              fontSize: 12.5,
              color: '#3a3a3c',
              fontVariantNumeric: 'tabular-nums',
              whiteSpace: 'nowrap',
            }}
          >
            {data ? `${data.width} × ${data.height} px · ${data.frames} 帧` : '加载中…'}
          </span>

          <div
            style={{
              display: 'inline-flex',
              background: 'rgba(0, 0, 0, 0.06)',
              borderRadius: 7,
              padding: 2,
              gap: 2,
            }}
          >
            <button
              type="button"
              onClick={() => setZoomMode('fit')}
              style={{
                border: 0,
                borderRadius: 5,
                padding: '3px 9px',
                fontSize: 12,
                cursor: 'pointer',
                background: zoomMode === 'fit' ? '#fff' : 'transparent',
                color: zoomMode === 'fit' ? '#1c1c1e' : '#6e6e73',
                boxShadow: zoomMode === 'fit' ? '0 1px 2px rgba(0,0,0,0.08)' : undefined,
              }}
            >
              适应宽度
            </button>
            <button
              type="button"
              onClick={() => setZoomMode('actual')}
              style={{
                border: 0,
                borderRadius: 5,
                padding: '3px 9px',
                fontSize: 12,
                cursor: 'pointer',
                background: zoomMode === 'actual' ? '#fff' : 'transparent',
                color: zoomMode === 'actual' ? '#1c1c1e' : '#6e6e73',
                boxShadow: zoomMode === 'actual' ? '0 1px 2px rgba(0,0,0,0.08)' : undefined,
              }}
            >
              100%
            </button>
          </div>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 4 }}>
          <button
            type="button"
            className="sn-btn"
            disabled={busy || !data}
            title="保存到桌面"
            onClick={handleSave}
            style={{ width: 'auto', padding: '0 9px', gap: 5, fontSize: 12.5 }}
          >
            <IconSave size={15} />
            <span>保存</span>
          </button>
          <button
            type="button"
            className="sn-btn"
            disabled={busy || !data}
            title="复制图片"
            onClick={handleCopy}
            style={{ width: 'auto', padding: '0 9px', gap: 5, fontSize: 12.5 }}
          >
            <IconCopy size={15} />
            <span>复制</span>
          </button>
          <button
            type="button"
            className="sn-btn"
            disabled={busy || !data}
            title="贴图（钉在屏幕上）"
            onClick={handlePin}
            style={{ width: 'auto', padding: '0 9px', gap: 5, fontSize: 12.5 }}
          >
            <IconPin size={15} />
            <span>贴图</span>
          </button>

          <div className="sn-div" />

          <button
            type="button"
            className="sn-primary"
            disabled={busy || !data}
            title="送入 OCR 文字识别"
            onClick={handleOcr}
          >
            <IconScanText size={14} />
            <span>识别</span>
          </button>

          <button
            type="button"
            className="sn-btn"
            title="关闭预览 (Esc)"
            onClick={handleClose}
          >
            <IconX size={16} />
          </button>
        </div>
      </header>

      {/* 可滚动长图主视图（用 block + margin: 0 auto 居中，避免 100% 超宽图左侧被 flex 裁出负滚动区） */}
      <main
        style={{
          flex: 1,
          minHeight: 0,
          overflow: 'auto',
          padding: 20,
        }}
      >
        {data ? (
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
                    borderRadius: 6,
                    boxShadow: '0 6px 24px rgba(0, 0, 0, 0.14), 0 0 0 1px rgba(0, 0, 0, 0.06)',
                  }
                : {
                    width: actualCssWidth,
                    maxWidth: 'none',
                    height: 'auto',
                    display: 'block',
                    margin: '0 auto',
                    background: '#fff',
                    borderRadius: 4,
                    boxShadow: '0 6px 24px rgba(0, 0, 0, 0.14), 0 0 0 1px rgba(0, 0, 0, 0.06)',
                  }
            }
          />
        ) : (
          <div style={{ marginTop: 80, textAlign: 'center', color: '#8e8e93', fontSize: 13 }}>正在加载长截图…</div>
        )}
      </main>

      {/* 底部轻提示 */}
      {toast && (
        <div
          style={{
            position: 'fixed',
            bottom: 20,
            left: '50%',
            transform: 'translateX(-50%)',
            padding: '7px 14px',
            borderRadius: 8,
            fontSize: 12.5,
            fontWeight: 500,
            color: '#fff',
            background: toast.isError ? 'rgba(217, 48, 37, 0.92)' : 'rgba(28, 28, 30, 0.86)',
            boxShadow: '0 4px 16px rgba(0, 0, 0, 0.2)',
            pointerEvents: 'none',
          }}
        >
          {toast.text}
        </div>
      )}
    </div>
  );
}
