import { useCallback, useLayoutEffect, useRef, useState } from "react";

const OVERSCAN = 8;

/// 固定行高的虚拟列表：只渲染视口附近的行。
export function useVirtualRows(count: number, rowHeight: number) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [viewport, setViewport] = useState({ top: 0, height: 0 });

  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    const measure = () => {
      const top = container.scrollTop;
      const height = container.clientHeight;
      // 滚动不足一行时不触发重渲染
      setViewport((current) =>
        Math.floor(current.top / rowHeight) === Math.floor(top / rowHeight) && current.height === height
          ? current
          : { top, height });
    };
    measure();
    container.addEventListener("scroll", measure, { passive: true });
    const observer = new ResizeObserver(measure);
    observer.observe(container);
    return () => {
      container.removeEventListener("scroll", measure);
      observer.disconnect();
    };
  }, [rowHeight]);

  const scrollToRow = useCallback((index: number, center = false) => {
    const container = containerRef.current;
    if (!container) return;
    const top = index * rowHeight;
    const visible = top >= container.scrollTop && top + rowHeight <= container.scrollTop + container.clientHeight;
    if (visible && !center) return;
    if (center) {
      container.scrollTop = top - (container.clientHeight - rowHeight) / 2;
    } else if (top < container.scrollTop) {
      container.scrollTop = top;
    } else {
      container.scrollTop = top + rowHeight - container.clientHeight;
    }
  }, [rowHeight]);

  const isRowVisible = useCallback((index: number) => {
    const container = containerRef.current;
    if (!container) return false;
    const top = index * rowHeight;
    return top >= container.scrollTop && top + rowHeight <= container.scrollTop + container.clientHeight;
  }, [rowHeight]);

  const start = Math.max(0, Math.floor(viewport.top / rowHeight) - OVERSCAN);
  const end = Math.min(count, Math.ceil((viewport.top + viewport.height) / rowHeight) + OVERSCAN);
  return { containerRef, start, end, totalHeight: count * rowHeight, scrollToRow, isRowVisible };
}
