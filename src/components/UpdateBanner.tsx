import { describeUpdateState, useUpdateStore } from '../stores/updateStore';

/// 应用内更新的全局横幅：检查、下载进度、安装/重启都在这里完成，
/// 不再跳浏览器下载安装包。
export default function UpdateBanner() {
  const { phase, version, percent, message, checkForUpdate, installUpdate, dismiss } = useUpdateStore();
  if (phase === 'idle') return null;

  const busy = phase === 'checking' || phase === 'downloading' || phase === 'installing';
  const tone = phase === 'error' ? '#B3261E' : '#0B57D0';

  return (
    <div
      style={{
        display: 'flex',
        alignItems: 'center',
        gap: 10,
        padding: '8px 12px',
        background: phase === 'error' ? '#FFF1F0' : '#F2F7FF',
        borderBottom: `0.5px solid ${phase === 'error' ? '#F5C2BE' : '#D6E4FF'}`,
        fontSize: 12,
        color: tone,
        flexShrink: 0,
      }}
    >
      <span style={{ flex: 1, minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
        {describeUpdateState({ phase, version, percent, message })}
      </span>

      {phase === 'downloading' && (
        <div style={{ width: 120, height: 4, borderRadius: 2, background: 'rgba(11,87,208,0.18)', overflow: 'hidden' }}>
          <div
            style={{
              width: percent >= 0 ? `${percent}%` : '35%',
              height: '100%',
              borderRadius: 2,
              background: '#0B57D0',
              transition: 'width 120ms linear',
            }}
          />
        </div>
      )}

      {phase === 'available' && (
        <button
          onClick={() => void installUpdate()}
          style={{ padding: '4px 10px', border: 'none', borderRadius: 8, background: '#0B57D0', color: '#fff', fontSize: 12, fontWeight: 600, cursor: 'pointer' }}
        >
          下载并安装
        </button>
      )}
      {phase === 'error' && (
        <button
          onClick={() => void checkForUpdate()}
          style={{ padding: '4px 10px', border: 'none', borderRadius: 8, background: '#B3261E', color: '#fff', fontSize: 12, cursor: 'pointer' }}
        >
          重试
        </button>
      )}
      {!busy && (
        <button
          onClick={dismiss}
          title="关闭"
          style={{ padding: '4px 8px', border: 'none', borderRadius: 8, background: 'transparent', color: tone, fontSize: 12, cursor: 'pointer' }}
        >
          ✕
        </button>
      )}
    </div>
  );
}
