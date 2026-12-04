import { useState, useEffect, useCallback } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';
import PinPanel from './PinPanel';

interface LastScreenshot {
  path: string;
  base64: string;
}

type Feedback = { ok: boolean; msg: string } | null;

const base64ToBytes = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));

/// 主窗口「截图贴图」页：发起截图 + 最近一张截图的回显与四操作（保存/复制/贴图/识别）
export default function SnipastePanel() {
  const [capturing, setCapturing] = useState(false);
  const [shot, setShot] = useState<LastScreenshot | null>(null);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<Feedback>(null);

  const refresh = useCallback(async () => {
    try {
      setShot(await invoke<LastScreenshot | null>('snipaste_last_screenshot'));
    } catch {
      setShot(null);
    }
  }, []);

  // 挂载与窗口从隐藏恢复（截图完成回到主窗口）时刷新回显
  useEffect(() => {
    refresh();
    const onVisible = () => {
      if (document.visibilityState === 'visible') refresh();
    };
    document.addEventListener('visibilitychange', onVisible);
    return () => document.removeEventListener('visibilitychange', onVisible);
  }, [refresh]);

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

  const runAction = async (label: string, fn: () => Promise<void>, doneMsg: string) => {
    if (busy || !shot) return;
    setBusy(true);
    try {
      await fn();
      showFeedback(true, doneMsg);
    } catch (err) {
      showFeedback(false, `${label}失败：${err}`);
    } finally {
      setBusy(false);
    }
  };

  const handleSave = () =>
    runAction('保存', async () => {
      await invoke('snipaste_save_screenshot', { data: Array.from(base64ToBytes(shot!.base64)) });
    }, '已保存到桌面');

  const handleCopy = () =>
    runAction('复制', async () => {
      await invoke('snipaste_copy_to_clipboard', { data: Array.from(base64ToBytes(shot!.base64)) });
    }, '已复制到剪贴板');

  const handlePin = () => runAction('贴图', async () => { await invoke('snipaste_pin_last_screenshot'); }, '已贴到屏幕');
  const handleOcr = () => runAction('识别', async () => { await emit('snipaste-ocr', { path: shot!.path }); }, '正在识别…');

  const actionBtn = (label: string, onClick: () => void, color = '#007AFF') => (
    <button
      onClick={onClick}
      disabled={busy || !shot}
      style={{
        border: '0.5px solid var(--system-gray4)',
        background: 'var(--system-bg)',
        color,
        fontSize: 12,
        padding: '3px 10px',
        borderRadius: 6,
        cursor: busy || !shot ? 'default' : 'pointer',
        opacity: busy || !shot ? 0.5 : 1,
      }}
    >
      {label}
    </button>
  );

  return (
    <div>
      <div style={{ borderBottom: '0.5px solid var(--system-gray5)', background: 'var(--system-bg)', padding: 12 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
          <button onClick={startCapture} disabled={capturing} className="screenshot-btn">
            {capturing ? '截图中...' : '开始截图'}
          </button>
          <span style={{ fontSize: 11, color: 'var(--system-gray)' }}>
            框选区域后可直接标注、贴图或识别
          </span>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginTop: 10 }}>
          <span style={{ fontSize: 12, color: 'var(--system-gray)', fontWeight: 500 }}>最近截图</span>
          {shot && (
            <div style={{ display: 'flex', gap: 6 }}>
              {actionBtn('保存', handleSave)}
              {actionBtn('复制', handleCopy)}
              {actionBtn('贴图', handlePin)}
              {actionBtn('识别', handleOcr)}
            </div>
          )}
        </div>

        {feedback && (
          <div style={{ marginTop: 8, fontSize: 11.5, color: feedback.ok ? '#34C759' : '#FF3B30' }}>
            {feedback.ok ? '✓ ' : '⚠ '}
            {feedback.msg}
          </div>
        )}

        {shot ? (
          <div
            style={{
              marginTop: 8,
              maxHeight: 260,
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

      <PinPanel />
    </div>
  );
}
