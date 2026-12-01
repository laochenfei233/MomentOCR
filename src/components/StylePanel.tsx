import { useSnipasteStore, type FontFamily } from '../stores/snipasteStore';

const FAMILIES: { id: FontFamily; label: string; title: string; style?: React.CSSProperties }[] = [
  { id: 'sans', label: '黑', title: '无衬线（系统默认）' },
  { id: 'serif', label: '宋', title: '衬线', style: { fontFamily: 'serif' } },
  { id: 'mono', label: '等', title: '等宽', style: { fontFamily: 'monospace' } },
];

/// 标注样式面板：线宽 / 字号 / 粗斜体 / 字体族。
/// 截图覆盖层与贴图窗口共用，读写同一个（按窗口独立的）snipasteStore。
export default function StylePanel({ style }: { style?: React.CSSProperties }) {
  const {
    strokeWidth, setStrokeWidth,
    fontSize, setFontSize,
    fontFamily, setFontFamily,
    bold, setBold,
    italic, setItalic,
  } = useSnipasteStore();

  return (
    <div
      className="sn-style sn-glass"
      style={style}
      onMouseDown={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onContextMenu={(e) => e.stopPropagation()}
    >
      <label className="sn-style-row">
        <span>线宽</span>
        <input type="range" min={1} max={20} value={strokeWidth}
          onChange={(e) => setStrokeWidth(Number(e.target.value))} />
        <span className="sn-style-val">{strokeWidth}px</span>
      </label>
      <label className="sn-style-row">
        <span>字号</span>
        <input type="range" min={10} max={48} value={fontSize}
          onChange={(e) => setFontSize(Number(e.target.value))} />
        <span className="sn-style-val">{fontSize}px</span>
      </label>
      <div className="sn-style-row">
        <span>字形</span>
        <div className="sn-style-seg">
          <button className="sn-btn" data-active={bold} title="粗体"
            style={{ width: 26, height: 24, fontWeight: 700 }}
            onClick={() => setBold(!bold)}>B</button>
          <button className="sn-btn" data-active={italic} title="斜体"
            style={{ width: 26, height: 24, fontStyle: 'italic' }}
            onClick={() => setItalic(!italic)}>I</button>
        </div>
        <div className="sn-style-seg" style={{ marginLeft: 'auto' }}>
          {FAMILIES.map((f) => (
            <button key={f.id} className="sn-btn" data-active={fontFamily === f.id} title={f.title}
              style={{ width: 26, height: 24, ...f.style }}
              onClick={() => setFontFamily(f.id)}>{f.label}</button>
          ))}
        </div>
      </div>
    </div>
  );
}
