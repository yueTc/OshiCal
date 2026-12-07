import { useEffect, useRef, useState } from "react";

/**
 * 跟踪吸顶标题条是否已经贴住窗口顶部。
 * 组件只有在真正吸附后才显示遮罩，避免未滚动时盖住页面顶部的横幅。
 */
export function useStickyHeader<T extends HTMLElement>() {
  const stickyRef = useRef<T>(null);
  const [stickyPinned, setStickyPinned] = useState(false);

  useEffect(() => {
    const element = stickyRef.current;
    if (!element) {
      return;
    }
    const main = element.closest<HTMLElement>(".main-content");
    let frame = 0;
    const measure = () => {
      frame = 0;
      const top = main && getComputedStyle(main).overflowY === "auto"
        ? main.getBoundingClientRect().top
        : 0;
      const bounds = element.getBoundingClientRect();
      const pinned = bounds.height > 0 && bounds.top <= top + 0.5;
      setStickyPinned((current) => (current === pinned ? current : pinned));
    };
    const schedule = () => {
      if (!frame) {
        frame = window.requestAnimationFrame(measure);
      }
    };
    measure();
    window.addEventListener("scroll", schedule, { passive: true });
    main?.addEventListener("scroll", schedule, { passive: true });
    window.addEventListener("resize", schedule);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(schedule);
    observer?.observe(element);
    if (main) observer?.observe(main);
    return () => {
      observer?.disconnect();
      main?.removeEventListener("scroll", schedule);
      window.removeEventListener("scroll", schedule);
      window.removeEventListener("resize", schedule);
      if (frame) {
        window.cancelAnimationFrame(frame);
      }
    };
  }, []);

  return { stickyRef, stickyPinned };
}
