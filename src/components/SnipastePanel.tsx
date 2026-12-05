import { useState, useEffect, useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';
import PinPanel from './PinPanel';

interface LastScreenshot {
  path: string;
  base64: string;
}

interface LongShotData {
  path: string;
  width: number;
  height: number;
  frames: number;
  base64: string;
}

type Feedback = { ok: boolean; msg: string } | null;

const base64ToBytes = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));

const actionBtnStyle = (disabled: boolean, color = '#007AFF') => ({
  border: '0.5px solid var(--system-gray4)',
  background: 'var(--system-bg)',
  color,
  fontSize: 12,
  padding: '3px 10px',
  borderRadius: 6,
  cursor: disabled ? 'default' : 'pointer',
  opacity: disabled ? 0.5 : 1,
});

/// 主窗口「截图贴图」页：发起截图/长截图 + 两类结果回显（保存/复制/贴图/识别）
export default function SnipastePanel() {
  const [capturing, setCapturing] = useState(false);
  const [shot, setShot] = useState<LastScreenshot | null>(null);
  const [longShot, setLongShot] = useState<LongShotData | null>(null);
  const [longZoom, setLongZoom] = useState<'fit' | 'actual'>('fit');
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<Feedback>(null);

  const refreshShot = useCallback(async () => {
    try {
      setShot(await invoke<LastScreenshot | null>('snipaste_last_screenshot'));
    } catch {
      setShot(null);
    }
  }, []);

  const refreshLong = useCallback(async () => {
    try {
      setLongShot(await invoke<LongShotData>('scroll_preview_get_result'));
    } catch {
      setLongShot(null);
    }
  }, []);

  // 挂载与窗口从隐藏恢复（截图/拼接完成回到主窗口）时刷新回显；
  // 长截图拼接完成事件（悬浮工具条四操作后也会触发）只刷新数据，不抢页签
  useEffect(() => {
    refreshShot();
    refreshLong();
    const onVisible = () => {
      if (document.visibilityState === 'visible') {
        refreshShot();
        refreshLong();
      }
    };
    document.addEventListener('visibilitychange', onVisible);
    const u1 = listen('scroll-capture-finished', () => refreshLong());
    return () => {
      document.removeEventListener('visibilitychange', onVisible);
      u1.then((fn) => fn());
    };
  }, [refreshShot, refreshLong]);

  // 会话取消/出错时主窗口会被还原，复位按钮态
  useEffect(() => {
    const u1 = listen('snipaste-cancel', () => setCapturing(false));
    const u2 = listen('snipaste-error', () => setCapturing(false));
    return () => {
      u1.then((fn) => fn());
      u2.then((fn) => fn());
    };
  }, []);

  const showFeedback = (ok: boolean, msg: string) => {
    setFeedback({ ok, msg });
    window.setTimeout(() => {
      setFeedback((curr) => (curr?.msg === msg ? null : curr));
    }, 2400);
  };

  const startCapture = async () => {
    if (capturing) return;
    setCapturing(true);
    try {
      await invoke('start_snipaste');
    } catch (err) {
      showFeedback(false, `截图启动失败：${err}`);
    } finally {
      setCapturing(false);
    }
  };

  const runLongAction = async (label: string, fn: () => Promise<void>, doneMsg: string | null) => {
    if (busy || !longShot) return;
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

  const longSave = () => runLongAction('保存', async () => { await invoke('scroll_preview_save'); }, '已保存到桌面');
  const longCopy = () => runLongAction('复制', async () => { await invoke('scroll_preview_copy'); }, '已复制到剪贴板');
  const longPin = () => runLongAction('贴图', async () => { await invoke('scroll_preview_pin'); }, null);
  const longOcr = () => runLongAction('识别', async () => { await invoke('scroll_preview_ocr'); }, '正在识别…');
  const longClear = () => runLongAction('清除', async () => { await invoke('scroll_preview_close'); }, null);

  const actionBtn = (label: string, onClick: () => void, disabled: boolean, color = '#007AFF') => (
    <button onClick={onClick} disabled={disabled} style={actionBtnStyle(disabled, color)}>
      {label}
    </button>
  );

  const dpr = window.devicePixelRatio || 1;

  return (
    <div>
      {/* 开始入口：截图与长截图放在一起 */}
      <div style={{ borderBottom: '0.5px solid var(--system-gray5)', background: 'var(--system-bg)', padding: 12 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
          <button onClick={startCapture} disabled={capturing} className="screenshot-btn">
            {capturing ? '截图中...' : '开始截图'}
          </button>
          <span style={{ fontSize: 11, color: 'var(--system-gray)' }}>
            框选区域后在工具栏选择：标注 / 贴图 / 识别，或点「长截图」开始滚动拼接
          </span>
        </div>
      </div>

      {/* 最近截图回显 */}
      <div style={{ borderBottom: '0.5px solid var(--system-gray5)', background: 'var(--system-bg)', padding: 12 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <span style={{ fontSize: 12, color: 'var(--system-gray)', fontWeight: 500 }}>最近截图</span>
          {shot && (
            <div style={{ display: 'flex', gap: 6 }}>
              {actionBtn('保存', async () => {
                await invoke('snipaste_save_screenshot', { data: Array.from(base64ToBytes(shot.base64)) });
                showFeedback(true, '已保存到桌面');
              }, busy)}
              {actionBtn('复制', async () => {
                await invoke('snipaste_copy_to_clipboard', { data: Array.from(base64ToBytes(shot.base64)) });
                showFeedback(true, '已复制到剪贴板');
              }, busy)}
              {actionBtn('贴图', async () => { await invoke('snipaste_pin_last_screenshot'); }, busy)}
              {actionBtn('识别', async () => { await emit('snipaste-ocr', { path: shot.path }); }, busy)}
            </div>
          )}
        </div>

        {shot ? (
          <div
            style={{
              marginTop: 8,
              maxHeight: 220,
              overflow: 'auto',
              borderRadius: 8,
              border: '0.5px solid var(--system-gray5)',
              background: '#fff',
            }}
          >
            <img
              src={`data:image/png;base64,${shot.base64}`}
              alt="最近截图"
              draggable={false}
              style={{ maxWidth: '100%', width: 'auto', height: 'auto', display: 'block' }}
            />
          </div>
        ) : (
          <div style={{ marginTop: 8, fontSize: 11, color: 'var(--system-gray)' }}>
            还没有截图 · 点击「开始截图」框选屏幕区域
          </div>
        )}
      </div>

      {/* 最近长截图回显（悬浮工具条「保存/复制/贴图/识别」的结果同样记录在此） */}
      <div style={{ borderBottom: '0.5px solid var(--system-gray5)', background: 'var(--system-bg)', padding: 12 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
          <span style={{ fontSize: 12, color: 'var(--system-gray)', fontWeight: 500 }}>最近长截图</span>
          {longShot && (
            <>
              <span style={{ fontSize: 11, color: 'var(--system-gray)', fontVariantNumeric: 'tabular-nums' }}>
                {longShot.width} × {longShot.height} px · {longShot.frames} 帧
              </span>
              <div style={{ display: 'inline-flex', background: 'rgba(0,0,0,0.06)', borderRadius: 6, padding: 2, gap: 2 }}>
                {(['fit', 'actual'] as const).map((m) => (
                  <button
                    key={m}
                    onClick={() => setLongZoom(m)}
                    style={{
                      border: 0,
                      borderRadius: 4,
                      padding: '2px 8px',
                      fontSize: 11,
                      cursor: 'pointer',
                      background: longZoom === m ? '#fff' : 'transparent',
                      color: longZoom === m ? '#1c1c1e' : '#6e6e73',
                      boxShadow: longZoom === m ? '0 1px 2px rgba(0,0,0,0.08)' : undefined,
                    }}
                  >
                    {m === 'fit' ? '适应宽度' : '100%'}
                  </button>
                ))}
              </div>
              <div style={{ display: 'flex', gap: 6 }}>
                {actionBtn('保存', longSave, busy)}
                {actionBtn('复制', longCopy, busy)}
                {actionBtn('贴图', longPin, busy)}
                {actionBtn('识别', longOcr, busy)}
                {actionBtn('清除', longClear, busy, '#FF3B30')}
              </div>
            </>
          )}
        </div>

        {feedback && (
          <div style={{ marginTop: 6, fontSize: 11.5, color: feedback.ok ? '#34C759' : '#FF3B30' }}>
            {feedback.ok ? '✓ ' : '⚠ '}
            {feedback.msg}
          </div>
        )}

        {longShot ? (
          <div
            style={{
              marginTop: 8,
              maxHeight: 260,
              overflow: 'auto',
              borderRadius: 8,
              border: '0.5px solid var(--system-gray5)',
              background: '#f7f8fb',
              padding: 8,
            }}
          >
            <img
              src={`data:image/png;base64,${longShot.base64}`}
              alt="最近长截图"
              draggable={false}
              style={
                longZoom === 'fit'
                  ? { maxWidth: '100%', width: 'auto', height: 'auto', display: 'block', margin: '0 auto', background: '#fff', borderRadius: 4 }
                  : { width: Math.round(longShot.width / dpr), maxWidth: 'none', height: 'auto', display: 'block', margin: '0 auto', background: '#fff', borderRadius: 4 }
              }
            />
          </div>
        ) : (
          <div style={{ marginTop: 8, fontSize: 11, color: 'var(--system-gray)' }}>
            还没有长截图 · 开始截图后点工具栏中的「长截图」图标
          </div>
        )}
      </div>

      <PinPanel />
    </div>
  );
}
