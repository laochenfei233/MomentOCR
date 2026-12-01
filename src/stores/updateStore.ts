import { create } from 'zustand';
import { check, type Update } from '@tauri-apps/plugin-updater';
import { relaunch } from '@tauri-apps/plugin-process';

export type UpdatePhase = 'idle' | 'checking' | 'available' | 'downloading' | 'installing' | 'done' | 'error';

interface UpdateState {
  phase: UpdatePhase;
  version: string | null;
  /** 下载进度 0–100；-1 表示总大小未知 */
  percent: number;
  message: string | null;
  checkForUpdate: () => Promise<void>;
  installUpdate: () => Promise<void>;
  dismiss: () => void;
}

// Update 对象不放进 zustand state（含方法，序列化无意义），模块内持有即可
let pending: Update | null = null;

function errText(err: unknown): string {
  if (typeof err === 'string') return err;
  const msg = (err as { message?: unknown })?.message;
  return typeof msg === 'string' && msg ? msg : String(err);
}

export const useUpdateStore = create<UpdateState>((set, get) => ({
  phase: 'idle',
  version: null,
  percent: -1,
  message: null,

  checkForUpdate: async () => {
    const phase = get().phase;
    if (phase === 'checking' || phase === 'downloading' || phase === 'installing') return;
    set({ phase: 'checking', version: null, percent: -1, message: null });
    try {
      const update = await check();
      if (!update) {
        pending = null;
        set({ phase: 'done', message: '已是最新版本' });
        return;
      }
      pending = update;
      set({ phase: 'available', version: update.version });
    } catch (err) {
      set({ phase: 'error', message: errText(err) });
    }
  },

  installUpdate: async () => {
    if (!pending || get().phase !== 'available') return;
    set({ phase: 'downloading', percent: -1, message: null });
    let total = 0;
    let done = 0;
    try {
      await pending.downloadAndInstall((event) => {
        if (event.event === 'Started') {
          total = event.data.contentLength ?? 0;
          done = 0;
          set({ percent: total > 0 ? 0 : -1 });
        } else if (event.event === 'Progress') {
          done += event.data.chunkLength;
          if (total > 0) set({ percent: Math.min(99, Math.round((done * 100) / total)) });
        } else if (event.event === 'Finished') {
          set({ percent: 100 });
        }
      });
      // Windows 上安装器会自行结束进程，这行主要给 macOS/Linux 用
      set({ phase: 'installing', message: '安装完成，正在重启…' });
      await relaunch();
    } catch (err) {
      set({ phase: 'error', message: errText(err) });
    }
  },

  dismiss: () => {
    pending = null;
    set({ phase: 'idle', version: null, percent: -1, message: null });
  },
}));

/// 主窗口横幅与设置页共用的状态文案
export function describeUpdateState(s: Pick<UpdateState, 'phase' | 'version' | 'percent' | 'message'>): string {
  switch (s.phase) {
    case 'checking': return '正在检查更新…';
    case 'available': return `发现新版本 v${s.version}`;
    case 'downloading': return `正在下载 v${s.version}…${s.percent >= 0 ? ` ${s.percent}%` : ''}`;
    case 'installing': return s.message || '正在安装，应用即将重启…';
    case 'done': return s.message || '已是最新版本';
    case 'error': return `检查更新失败：${s.message ?? '未知错误'}`;
    default: return '';
  }
}
