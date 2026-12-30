import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RingNavigator, type NavSnapshot } from "../rings/navigator";
import { directRingEnabled, setMergeSlice, type Item } from "../rings/rings";
import { inspectDrop, openWorkshop, pasteClipboard } from "../shared/api";
import { dropInfo } from "../shared/fileKinds";

/**
 * Cmd/Ctrl+V on the circle: the pasted files open the ring, and the user
 * picks a slice with the mouse (move + click) instead of dragging.
 * Cmd/Ctrl+, opens the Ring Workshop. Esc cancels.
 */
export function usePastePicker(onPick: (paths: string[], item: Item, count: number) => void, onError: (msg: string) => void) {
  const [nav, setNav] = useState<NavSnapshot | null>(null);
  const [count, setCount] = useState(0);
  const navigator = useRef<RingNavigator | null>(null);
  const paths = useRef<string[]>([]);
  const fileCount = useRef(0);

  const close = useCallback(() => {
    navigator.current = null;
    setNav(null);
    void invoke("set_ring_open", { open: false }).catch(() => {});
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === "v") {
        e.preventDefault();
        pasteClipboard()
          .then(async (p) => {
            const info = dropInfo(p, await inspectDrop(p));
            paths.current = p;
            fileCount.current = info.count;
            setMergeSlice(info.count);
            navigator.current = new RingNavigator(directRingEnabled() ? "direct" : (info.kind ?? "lobby"));
            setCount(info.count);
            setNav(navigator.current.snapshot());
            void invoke("set_ring_open", { open: true }).catch(() => {});
          })
          .catch((err: unknown) => onError(String(err)));
      } else if (mod && e.key === ",") {
        e.preventDefault();
        void openWorkshop();
      } else if (e.key === "Escape" && navigator.current) {
        close();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [close, onError]);

  const onPointerMove = useCallback((e: React.PointerEvent) => {
    const n = navigator.current;
    if (n && n.move(e.clientX, e.clientY, performance.now())) setNav(n.snapshot());
  }, []);

  const onClick = useCallback(
    (e: React.MouseEvent) => {
      const n = navigator.current;
      if (!n) return;
      const item = n.resolveDrop(e.clientX, e.clientY, performance.now());
      const hovered = n.snapshot();
      // Clicking a nav slice is already handled by move(); the core cancels.
      if (item) {
        close();
        onPick(paths.current, item, fileCount.current);
      } else if (hovered.hovered === null) {
        close();
      }
    },
    [close, onPick],
  );

  return { nav, count, onPointerMove, onClick, active: nav !== null };
}
