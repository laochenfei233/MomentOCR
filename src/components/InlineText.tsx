import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { TEXT_LINE_HEIGHT } from '../lib/annotations';

interface InlineTextProps {
  /** 文字锚点（CSS 坐标，与 canvas 的 fillText 基线一致） */
  x: number;
  y: number;
  color: string;
  initial?: string;
  onCommit: (text: string) => void;
  onCancel: () => void;
}

/// 画布内联文字输入：Enter 提交、Shift+Enter 换行、Esc 取消、失焦提交。
/// 截图覆盖层与贴图窗口共用，替代原来的浏览器 prompt()。
export default function InlineText({ x, y, color, initial = '', onCommit, onCancel }: InlineTextProps) {
  const [value, setValue] = useState(initial);
  const ref = useRef<HTMLTextAreaElement>(null);
  const doneRef = useRef(false);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.focus();
    el.select();
  }, []);

  // 跟随内容自适应宽高
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.width = '0px';
    el.style.height = '0px';
    el.style.width = `${Math.max(48, el.scrollWidth + 6)}px`;
    el.style.height = `${Math.max(TEXT_LINE_HEIGHT, el.scrollHeight)}px`;
  }, [value]);

  const finish = (fn: (text: string) => void) => {
    if (doneRef.current) return;
    doneRef.current = true;
    fn(value.trim());
  };

  return (
    <textarea
      ref={ref}
      className="sn-text-input"
      value={value}
      spellCheck={false}
      style={{
        left: x - 2,
        top: y - TEXT_LINE_HEIGHT + 2,
        color,
        fontSize: 16,
        lineHeight: `${TEXT_LINE_HEIGHT}px`,
      }}
      onMouseDown={(e) => e.stopPropagation()}
      onPointerDown={(e) => e.stopPropagation()}
      onChange={(e) => setValue(e.target.value)}
      onBlur={() => finish(onCommit)}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === 'Escape') {
          e.preventDefault();
          finish(() => onCancel());
        } else if (e.key === 'Enter' && !e.shiftKey) {
          e.preventDefault();
          finish(onCommit);
        }
      }}
    />
  );
}
