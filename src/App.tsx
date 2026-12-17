import { useState, useEffect, useRef } from 'react';
import ScreenshotTool from './components/ScreenshotTool';
import SnipastePanel from './components/SnipastePanel';
import UpdateBanner from './components/UpdateBanner';
import { useUpdateStore } from './stores/updateStore';
import FileUploader from './components/FileUploader';
import OcrResult from './components/OcrResult';
import Settings from './components/Settings';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useOcrStore } from './stores/ocrStore';
import { useSettingsStore } from './stores/settingsStore';
import { builtinPlugins, findPlugin, runOcr } from './plugins';
import { GOOGLE_TARGET_CODES } from './utils/languages';
import { validateShortcut, SHORTCUT_ACTION_LABELS, type ShortcutRegistration } from './utils/shortcut';

type Tab = 'screenshot' | 'file' | 'settings' | 'snipaste';

function App() {
  const [tab, setTab] = useState<Tab>('screenshot');
  const [showSettings, setShowSettings] = useState(false);
  const [showMenu, setShowMenu] = useState(false);
  const [showHistory, setShowHistory] = useState(false);
  const [ocrText, setOcrText] = useState('');
  const [translation, setTranslation] = useState('');
  const [translateFeedback, setTranslateFeedback] = useState<{ ok: boolean; msg: string } | null>(null);
  const { history, restoreFromHistory, clearHistory, result: storeResult } = useOcrStore();
  const { shortcuts, quickAction, config, activeOcrPlugin, activeTranslationPlugin, pluginSettings, language, setActiveOcrPlugin, setActiveTranslationPlugin, setPluginSetting } = useSettingsStore();

  const showTranslateFeedback = (ok: boolean, msg: string) => {
    setTranslateFeedback({ ok, msg });
    setTimeout(() => setTranslateFeedback(null), 4000);
  };

  // GPUI 主窗口首次切换：把旧 WebView localStorage 里的设置与历史一次性迁移给宿主
  useEffect(() => {
    let cancelled = false;
    const run = async () => {
      try {
        const needed = await invoke<boolean>('gpui_legacy_state_needed');
        if (!needed || cancelled) return;
        const s = useSettingsStore.getState() as any;
        const history = useOcrStore.getState().history;
        const settings = {
          activeOcrPlugin: s.activeOcrPlugin,
          activeTranslationPlugin: s.activeTranslationPlugin,
          pluginSettings: s.pluginSettings,
          startup: s.startup,
          language: s.language,
          afterRecognize: s.afterRecognize,
          style: s.style,
          config: s.config,
          quickAction: s.quickAction,
          shortcuts: s.shortcuts,
          screenshot: s.screenshot,
          translateSplit: s.translateSplit,
        };
        await invoke('gpui_import_legacy_state', {
          payload: JSON.stringify({ settings, history }),
        });
      } catch (err) {
        console.error('[gpui-migrate] failed:', err);
      }
    };
    // 等 zustand persist 完成 hydration 再导出
    const timer = window.setTimeout(run, 300);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, []);

  // 新识别结果（或从历史恢复）到达时，清空上一次的译文
  useEffect(() => { setTranslation(''); }, [storeResult]);

  // 迁移：已删除的插件（如 ai-translate）不再存在于列表时回退到默认项
  useEffect(() => {
    const ids = new Set(builtinPlugins.map((p) => p.id));
    if (!ids.has(activeOcrPlugin)) setActiveOcrPlugin('rapid-ocr');
    if (!ids.has(activeTranslationPlugin)) setActiveTranslationPlugin('google-translate');
  }, [activeOcrPlugin, activeTranslationPlugin, setActiveOcrPlugin, setActiveTranslationPlugin]);

  // 迁移：阿里百炼接入域名切换 —— 本地已保存的老 dashscope 地址 / 未替换的 WorkspaceId 占位符
  // 统一换成实测可直接访问的地域接入域名（无需业务空间 ID）
  useEffect(() => {
    const NEW_BAILIAN_BASE = 'https://trial.cn-beijing.maas.aliyuncs.com/compatible-mode/v1';
    for (const pid of ['qwen-vision', 'qwen-translate']) {
      const baseUrl = (pluginSettings[pid]?.baseUrl as string) || '';
      if (baseUrl.includes('dashscope.aliyuncs.com') || baseUrl.includes('{WorkspaceId}')) {
        setPluginSetting(pid, 'baseUrl', NEW_BAILIAN_BASE);
      }
    }
  }, [pluginSettings, setPluginSetting]);

  useEffect(() => {
    const handleClick = () => setShowMenu(false);
    if (showMenu) {
      document.addEventListener('click', handleClick);
      return () => document.removeEventListener('click', handleClick);
    }
  }, [showMenu]);

  // 全局快捷键监听（通过 ref 调用最新函数，避免闭包捕获旧状态）
  const translateRef = useRef<() => void>(() => {});
  const copyRef = useRef<() => void>(() => {});
  useEffect(() => {
    const unlisten = listen<{ action: string }>('global-shortcut-triggered', (event) => {
      const { action } = event.payload;
      switch (action) {
        case 'screenshot':
          invoke('start_snipaste', { mode: 'instant' })
            .catch((err) => console.error('[screenshot] start failed:', err));
          break;
        case 'copy':
          copyRef.current();
          break;
        case 'translate':
          translateRef.current();
          break;
        case 'snipaste':
          handleSnipaste();
          break;
      }
    });
    return () => { unlisten.then((fn) => fn()); };
  }, []);

  // snipaste overlay / 长截图预览窗的 OCR 结果：路径 → 走主识别管线（结果进 OcrResult 与历史）
  useEffect(() => {
    const runSnipasteOcr = async (imagePath: string) => {
      const { setProcessing, setResult, addToHistory } = useOcrStore.getState();
      const { activeOcrPlugin, pluginSettings, afterRecognize } = useSettingsStore.getState();
      setProcessing(true);
      try {
        const ocrResult = await runOcr(activeOcrPlugin, imagePath, pluginSettings);
        const result = { success: !ocrResult.startsWith('错误'), data: ocrResult, confidence: 0, language: 'auto' };
        setResult(result);
        addToHistory(result);
        if (afterRecognize.autoCopy && result.success) {
          try { await navigator.clipboard.writeText(result.data); } catch { /* 剪贴板不可用不影响识别 */ }
        }
      } catch (err) {
        setResult({ success: false, data: '', error: String(err) });
      } finally {
        setProcessing(false);
      }
      invoke('focus_main_window').catch(() => {});
    };
    // 识别结果的家在「截图识别」标签页：识别一触发就切过去
    const goHome = () => { setTab('screenshot'); setShowSettings(false); };
    const u1 = listen<{ path: string }>('snipaste-ocr', (e) => { goHome(); runSnipasteOcr(e.payload.path); });
    // 长截图拼接完成：结果由「截图」页自行回显，不抢当前页签
    const u2 = listen('scroll-capture-finished', () => { /* SnipastePanel 监听同一事件刷新回显 */ });
    return () => { u1.then((fn) => fn()); u2.then((fn) => fn()); };
  }, []);

  // 开机自启：系统里的启动项会被卸载/重装清掉（覆盖安装时 NSIS 会删除 Run 键），
  // 一旦与设置里存的状态不同步，开机就会静默失效。启动时对一次账，以设置为准补写。
  const [autostartIssue, setAutostartIssue] = useState<string | null>(null);
  useEffect(() => {
    (async () => {
      try {
        const enabledOnSystem = await invoke<boolean>('get_autostart');
        const { startup, setStartup } = useSettingsStore.getState();
        if (enabledOnSystem === startup.autoStart) return;
        if (startup.autoStart) {
          await invoke('set_autostart', { enable: true });
          setAutostartIssue(null);
        } else {
          // 系统里还开着但设置里已关：按系统实际状态显示，别让勾选状态骗人
          setStartup({ autoStart: enabledOnSystem });
        }
      } catch (err) {
        setAutostartIssue(`开机自启同步失败：${err}`);
      }
    })();
  }, []);

  // 注册全局快捷键
  const [shortcutIssues, setShortcutIssues] = useState<Record<string, string>>({});
  // 注册失败此前只在设置页可见，主界面按热键毫无反馈；启动横幅让冲突第一眼可见
  const [shortcutBannerClosed, setShortcutBannerClosed] = useState(false);
  const shortcutIssueEntries = Object.entries(shortcutIssues);
  useEffect(() => {
    const registerAll = async () => {
      // 先本地拦截：无修饰键的组合、其他软件的退出/关闭键都不送去注册，
      // 否则系统会把那些键从别的软件手里截走
      const enabled: Record<string, string> = {};
      const issues: Record<string, string> = {};
      for (const [action, combo] of Object.entries(shortcuts)) {
        if (!combo.trim()) continue;   // 未启用：不注册，按键留给其他软件
        const problem = validateShortcut(combo);
        if (problem) {
          issues[action] = `${problem}（已停用，请重新设置）`;
          continue;
        }
        enabled[action] = combo;
      }
      try {
        const results = await invoke<ShortcutRegistration[]>('register_shortcuts', { shortcuts: enabled });
        for (const r of results) {
          if (!r.ok && r.error) issues[r.action] = r.error;
        }
      } catch (err) {
        console.error('[shortcuts] register failed:', err);
        for (const action of Object.keys(enabled)) issues[action] = `注册失败：${err}`;
      }
      setShortcutIssues(issues);
    };
    registerAll();
  }, [shortcuts]);

  const handleCopy = async () => {
    if (!ocrText) return;
    try {
      await navigator.clipboard.writeText(ocrText);
    } catch {
      const textarea = document.createElement('textarea');
      textarea.value = ocrText;
      document.body.appendChild(textarea);
      textarea.select();
      document.execCommand('copy');
      document.body.removeChild(textarea);
    }
  };

  const handleTranslate = async () => {
    if (!ocrText.trim()) { showTranslateFeedback(false, '请先识别文字'); return; }
    // 翻译目标语言：设置里的「翻译目标」（大模型用中文名，Google 用语言代码）
    const targetName = language.translateTarget || '中文';
    const targetCode = GOOGLE_TARGET_CODES[targetName] || 'zh-CN';
    try {
      let result = '';
      const plugin = findPlugin(activeTranslationPlugin);
      const cfg = pluginSettings[activeTranslationPlugin] || {};
      const apiKey = (cfg.apiKey as string) || '';
      const baseUrl = (cfg.baseUrl as string) || plugin?.defaultBaseUrl || '';
      const model = (cfg.model as string) || plugin?.defaultModel || '';
      if (activeTranslationPlugin === 'google-translate') {
        // Google 用语言代码，大模型用中文名
        result = await invoke<string>('translate_google', { text: ocrText, targetLang: targetCode });
      } else if (activeTranslationPlugin === 'hymt-translate') {
        // 本地模型：不需要 Key/BaseURL/模型名，目标语言同样用中文名
        result = await invoke<string>('translate_hymt', { text: ocrText, targetLang: targetName });
      } else if (plugin?.type !== 'translation') {
        result = `未知翻译服务: ${activeTranslationPlugin}`;
      } else if (!apiKey) {
        result = '错误：未配置翻译 API Key';
      } else if (activeTranslationPlugin === 'claude-translate') {
        result = await invoke<string>('translate_claude', {
          baseUrl, apiKey, model, text: ocrText, targetLang: targetName,
        });
      } else if (!baseUrl) {
        result = `错误：缺少 baseUrl (${activeTranslationPlugin})`;
      } else if (!model) {
        result = '错误：未选择模型，请在设置中拉取模型列表后选择';
      } else {
        console.log('[translate]', activeTranslationPlugin, 'baseUrl=', baseUrl, 'model=', model);
        result = await invoke<string>('translate_custom', {
          baseUrl, apiKey, model, text: ocrText, targetLang: targetName,
        });
      }
      if (result.startsWith('错误') || result.startsWith('未知')) {
        showTranslateFeedback(false, result);
      } else if (result.trim()) {
        // 译文进入独立翻译框，不覆盖原文
        setTranslation(result);
        showTranslateFeedback(true, `翻译完成（→${targetName}）`);
      } else {
        showTranslateFeedback(false, '翻译返回为空');
      }
    } catch (err) {
      console.error('translate error:', err);
      showTranslateFeedback(false, `翻译失败：${err}`);
    }
  };

  const handleSnipaste = async () => {
    try {
      await invoke('start_snipaste');
    } catch (err) {
      console.error('Snipaste failed:', err);
    }
  };

  // 供快捷键调用最新版本的 handler
  translateRef.current = handleTranslate;
  copyRef.current = handleCopy;

  // 关窗口和点托盘都发生在原生侧，那边读不到这里的 store，把开关推过去
  useEffect(() => {
    invoke('set_tray_behavior', {
      closeToTray: quickAction.closeAction === '最小化到托盘',
      showOnClick: quickAction.trayClick === '显示窗口',
    }).catch((err) => console.error('[tray] sync behavior failed:', err));
    // macOS Dock 驻留开关同理；老用户 localStorage 缺键时 undefined === '隐藏' 即「驻留」
    invoke('set_dock_hidden', { hidden: quickAction.dockIcon === '隐藏' })
      .catch((err) => console.error('[dock] sync visibility failed:', err));
  }, [quickAction]);

  // 截图链路的致命错误（如 mac 未授权「屏幕录制」）要用户看得见：
  // 主窗口可能正缩在托盘里，先拉回前台再弹内容
  useEffect(() => {
    const u = listen<string>('snipaste-error', (e) => {
      invoke('focus_main_window').catch(() => {});
      alert(e.payload);
    });
    return () => { u.then((fn) => fn()); };
  }, []);

  // 菜单里的「退出」就该真退出。走 quit_app 而不是关窗口：
  // 关窗口会按设置的驻留策略被拦下来，变成点了没反应
  const handleExit = async () => {
    try {
      await invoke('quit_app');
    } catch (err) {
      console.error('[tray] quit failed:', err);
    }
  };

  const handleCheckUpdate = () => {
    setShowMenu(false);
    // 应用内更新：结果显示在顶部 UpdateBanner，下载/安装/重启都在应用内完成
    void useUpdateStore.getState().checkForUpdate();
  };

  const handleRestoreHistory = (id: string) => {
    restoreFromHistory(id);
    setShowHistory(false);
  };

  // 设置页面
  if (showSettings) {
    return (
      <div className="app-container">
        <header className="title-bar" style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
          <button onClick={() => setShowSettings(false)} style={{ display: 'flex', alignItems: 'center', gap: 4, fontSize: 13, background: 'none', border: 'none', cursor: 'pointer', color: '#007AFF', padding: '4px 8px', borderRadius: 6, whiteSpace: 'nowrap' }}>← 返回</button>
          <span className="text-sm font-medium" style={{ color: '#1c1c1e' }}>设置</span>
          <div style={{ width: 60 }} />
        </header>
      <UpdateBanner />
        <main style={{ flex: 1, overflow: 'hidden' }}><Settings shortcutIssues={shortcutIssues} autostartIssue={autostartIssue} /></main>
      </div>
    );
  }

  const showSidebar = tab === 'file';

  return (
    <div className="app-container">
      <header className="title-bar">
        <button className={`tool-btn ${tab === 'screenshot' && !showSettings ? 'active' : ''}`} title="截图识别" onClick={() => { setTab('screenshot'); setShowSettings(false); }}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"><path d="M23 19a2 2 0 01-2 2H3a2 2 0 01-2-2V8a2 2 0 012-2h4l2-3h6l2 3h4a2 2 0 012 2z"/><circle cx="12" cy="13" r="4"/></svg>
        </button>
        <button className={`tool-btn ${tab === 'file' && !showSettings ? 'active' : ''}`} title="文件识别" onClick={() => { setTab('file'); setShowSettings(false); }}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"><path d="M22 19a2 2 0 01-2 2H4a2 2 0 01-2-2V5a2 2 0 012-2h5l2 3h9a2 2 0 012 2z"/></svg>
        </button>
        <button className={`tool-btn ${tab === 'snipaste' && !showSettings ? 'active' : ''}`} title="截图贴图" onClick={() => { setTab('snipaste'); setShowSettings(false); }}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"><rect x="3" y="3" width="18" height="18" rx="2" ry="2"/><circle cx="8.5" cy="8.5" r="1.5"/><polyline points="21 15 16 10 5 21"/></svg>
        </button>
        <div className="flex-1" />
        <button className="tool-btn" title="翻译" onClick={handleTranslate}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"><path d="M5 8l6 6"/><path d="M4 14l6-6 2-3"/><path d="M2 5h12"/><path d="M7 2v3"/><path d="M22 22l-5-10-5 10"/><path d="M14 18h6"/></svg>
        </button>
        <button className="win-btn" onClick={(e) => { e.stopPropagation(); setShowMenu(!showMenu); }}>☰</button>
        {showMenu && (
          <div className="menu-dropdown" onClick={(e) => e.stopPropagation()}>
            <button className="menu-item" onClick={() => { setShowSettings(true); setShowMenu(false); }}>设置</button>
            <button className="menu-item" onClick={() => { setShowHistory(true); setShowMenu(false); }}>历史记录 ({history.length})</button>
            <button className="menu-item" onClick={handleCheckUpdate}>检查更新</button>
            <div className="menu-divider" />
            <button className="menu-item" style={{ color: '#FF3B30' }} onClick={handleExit}>退出</button>
          </div>
        )}
      </header>

      {!shortcutBannerClosed && shortcutIssueEntries.length > 0 && (
        <div style={{
          padding: '8px 16px',
          fontSize: 12,
          color: '#FF9500',
          background: 'rgba(255,149,0,0.08)',
          borderBottom: '0.5px solid rgba(255,149,0,0.25)',
          display: 'flex',
          alignItems: 'center',
          gap: 6,
        }}>
          <span>⚠</span>
          <span style={{ flex: 1 }}>
            {shortcutIssueEntries.map(([action, msg]) => `${SHORTCUT_ACTION_LABELS[action] || action}热键${msg}`).join('；')}
          </span>
          <button onClick={() => setShowSettings(true)} style={{ background: 'none', border: 'none', color: '#007AFF', cursor: 'pointer', fontSize: 12, whiteSpace: 'nowrap' }}>去设置</button>
          <button onClick={() => setShortcutBannerClosed(true)} title='不再提示' style={{ background: 'none', border: 'none', color: '#8E8E93', cursor: 'pointer', fontSize: 12 }}>✕</button>
        </div>
      )}

      <main className="main-content">
        {showSidebar && (
          <div className="side-panel">
            <div className="side-content">
              <FileUploader />
            </div>
          </div>
        )}
        <div className="result-panel">
          {tab === 'screenshot' && (
            <div style={{ borderBottom: '0.5px solid var(--system-gray5)', background: 'var(--system-bg)' }}>
              <ScreenshotTool />
            </div>
          )}
          {tab === 'snipaste' && <SnipastePanel />}
          {translateFeedback && (
            <div style={{
              padding: '8px 16px',
              fontSize: 12,
              color: translateFeedback.ok ? '#34C759' : '#FF3B30',
              background: translateFeedback.ok ? 'rgba(52,199,89,0.08)' : 'rgba(255,59,48,0.08)',
              borderBottom: `0.5px solid ${translateFeedback.ok ? 'rgba(52,199,89,0.25)' : 'rgba(255,59,48,0.25)'}`,
              display: 'flex',
              alignItems: 'center',
              gap: 6,
            }}>
              <span>{translateFeedback.ok ? '✓' : '⚠'}</span>
              <span>{translateFeedback.msg}</span>
            </div>
          )}
          <OcrResult
            onTextChange={setOcrText}
            translation={translation}
            translationLayout={language.translateLayout || '下方'}
          />
        </div>
      </main>

      <footer className="status-bar">
        <span className="text-xs" style={{ color: '#8E8E93' }}>字数：{config.wordCountMode === '字符模式' ? ocrText.length : ocrText.trim() ? ocrText.trim().split(/\s+/).length : 0}</span>
        <div className="flex items-center gap-1">
          <button className="status-icon" onClick={handleCopy}>
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 01-2-2V4a2 2 0 012-2h9a2 2 0 012 2v1"/></svg>
          </button>
          <button className="status-icon" onClick={() => setShowSettings(true)}>
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 00.33 1.82l.06.06a2 2 0 010 2.83 2 2 0 01-2.83 0l-.06-.06a1.65 1.65 0 00-1.82-.33 1.65 1.65 0 00-1 1.51V21a2 2 0 01-2 2 2 2 0 01-2-2v-.09A1.65 1.65 0 009 19.4a1.65 1.65 0 00-1.82.33l-.06.06a2 2 0 01-2.83 0 2 2 0 010-2.83l.06-.06a1.65 1.65 0 00.33-1.82 1.65 1.65 0 00-1.51-1H3a2 2 0 01-2-2 2 2 0 012-2h.09A1.65 1.65 0 004.6 9a1.65 1.65 0 00-.33-1.82l-.06-.06a2 2 0 010-2.83 2 2 0 012.83 0l.06.06a1.65 1.65 0 001.82.33H9a1.65 1.65 0 001-1.51V3a2 2 0 012-2 2 2 0 012 2v.09a1.65 1.65 0 001 1.51 1.65 1.65 0 001.82-.33l.06-.06a2 2 0 012.83 0 2 2 0 010 2.83l-.06.06a1.65 1.65 0 00-.33 1.82V9a1.65 1.65 0 001.51 1H21a2 2 0 012 2 2 2 0 01-2 2h-.09a1.65 1.65 0 00-1.51 1z"/></svg>
          </button>
        </div>
      </footer>

      {/* 历史记录弹窗 */}
      {showHistory && (
        <div style={{ position: 'fixed', inset: 0, background: 'rgba(0,0,0,0.5)', zIndex: 1000, display: 'flex', alignItems: 'center', justifyContent: 'center' }}
          onClick={() => setShowHistory(false)}>
          <div className="history-modal-card" style={{ background: 'white', borderRadius: 12, width: 400, maxHeight: 500, overflow: 'hidden' }}
            onClick={(e) => e.stopPropagation()}>
            <div style={{ padding: '12px 16px', borderBottom: '0.5px solid #E5E5EA', display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <span style={{ fontSize: 15, fontWeight: 600, color: '#1c1c1e' }}>历史记录</span>
              <div style={{ display: 'flex', gap: 8 }}>
                <button onClick={() => { clearHistory(); }} style={{ fontSize: 12, color: '#FF3B30', background: 'none', border: 'none', cursor: 'pointer' }}>清空</button>
                <button onClick={() => setShowHistory(false)} style={{ fontSize: 12, color: '#8E8E93', background: 'none', border: 'none', cursor: 'pointer' }}>关闭</button>
              </div>
            </div>
            <div style={{ maxHeight: 400, overflowY: 'auto' }}>
              {history.length === 0 ? (
                <div style={{ padding: 20, textAlign: 'center', color: '#AEAEB2', fontSize: 13 }}>暂无历史记录</div>
              ) : (
                history.map((entry) => (
                  <button key={entry.id} onClick={() => handleRestoreHistory(entry.id)}
                    style={{ width: '100%', textAlign: 'left', padding: '10px 16px', background: 'none', border: 'none', borderBottom: '0.5px solid #F2F2F7', cursor: 'pointer', display: 'block' }}>
                    <div style={{ display: 'flex', justifyContent: 'space-between', marginBottom: 4 }}>
                      <span style={{ fontSize: 11, color: '#AEAEB2' }}>{new Date(entry.timestamp).toLocaleString()}</span>
                      <span style={{ fontSize: 10, color: '#007AFF' }}>点击恢复</span>
                    </div>
                    <p style={{ fontSize: 12, color: '#1c1c1e', margin: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {entry.data.substring(0, 100)}...
                    </p>
                  </button>
                ))
              )}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

export default App;
