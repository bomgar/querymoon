import {
  type CompositionEvent,
  type FormEvent,
  type KeyboardEvent,
  type PointerEvent,
  useEffect,
  useRef,
  type WheelEvent,
} from "react";
import {
  attachEditor,
  type EditorSettings,
  type FontSettings,
  type GridFrame,
  getEditorSettings,
  getFontFallbacks,
  type MouseInput,
  type PasteSource,
  pasteIntoEditor,
  resizeEditor,
  sendEditorInput,
  sendEditorMouse,
} from "../backend";
import { describeError } from "../errorForwarding";
import { isMac } from "../platform";
import { CursorBlinker, cursorStyle, restartsBlink } from "./blink";
import { CursorAnimation, type Rect } from "./cursorAnimation";
import styles from "./EditorCanvas.module.css";
import { FOCUS_EDITOR_EVENT } from "./focus";
import { applyMonoFont, DEFAULT_FONT, fontSpecFrom, loadBundledFont } from "./font";
import { GridBuffer } from "./gridBuffer";
import { escapeText, isPasteShortcut, toNvimKey } from "./keys";
import { buttonName, cellAt, isPrimaryPaste, modifierString, WheelAccumulator } from "./mouse";
import {
  backgroundColor,
  type CellMetrics,
  cursorRect,
  type DrawContext,
  gridPixelSize,
  measureCell,
  type OverlayContext,
  render,
  renderCursor,
  renderCursorOverlay,
  type ThemeColors,
} from "./renderer";
import { gridSizeFor } from "./sizing";

export type EditorBackend = {
  attach: (onFrame: (frame: GridFrame) => void) => Promise<void>;
  input: (keys: string) => Promise<void>;
  resize: (cols: number, rows: number) => Promise<void>;
  mouse: (event: MouseInput) => Promise<void>;
  /** Pastes the clipboard or primary selection into Neovim. */
  paste: (source: PasteSource) => Promise<void>;
  /** Installed icon fonts to append to the font list. */
  fontFallbacks: () => Promise<string[]>;
  /** Loads the bundled font; `true` once it can be measured. */
  loadFont?: () => Promise<boolean>;
  /** `[editor]` settings; without them the cursor is not animated. */
  settings?: () => Promise<EditorSettings>;
};

const defaultBackend: EditorBackend = {
  attach: attachEditor,
  input: sendEditorInput,
  resize: resizeEditor,
  mouse: sendEditorMouse,
  paste: pasteIntoEditor,
  fontFallbacks: getFontFallbacks,
  loadFont: () => loadBundledFont(),
  settings: getEditorSettings,
};

/** Calls `callback` on the next animation frame; returns a cancel function. */
function nextFrame(callback: () => void): () => void {
  if (typeof window.requestAnimationFrame === "function") {
    const id = window.requestAnimationFrame(callback);
    return () => window.cancelAnimationFrame(id);
  }
  const id = setTimeout(callback, 16);
  return () => clearTimeout(id);
}

function themeColors(element: Element): ThemeColors {
  const style = getComputedStyle(element);
  const read = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback;
  return {
    foreground: read("--color-fg", "#e7e5e4"),
    background: read("--color-surface", "#1e2128"),
  };
}

/**
 * The default error handler. A module constant: the canvas setup depends on it,
 * and a new function per render would tear the canvas down and attach again on
 * every render of the pane (a resize to default metrics and back, #135).
 */
const logError = (message: string) => console.error(message);

/** Builds error handlers that prefix what failed. */
const reporter = (onError: (message: string) => void) => (what: string) => (err: unknown) =>
  onError(`${what}: ${describeError(err)}`);

/**
 * Draws the Neovim grid on a canvas, keeps the grid sized to the pane and
 * forwards keyboard (incl. IME / dead keys), mouse and wheel input. A hidden
 * textarea, placed at the cursor, holds focus so the webview delivers key and
 * composition events and shows IME candidates in the right spot.
 */
export function EditorCanvas({
  backend = defaultBackend,
  onError = logError,
  onFontSize,
}: {
  backend?: EditorBackend;
  onError?: (message: string) => void;
  /** Gets the font size in pixels. Must be stable, like `onError`. */
  onFontSize?: (px: number) => void;
}) {
  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const overlayRef = useRef<HTMLCanvasElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const bufferRef = useRef(new GridBuffer());
  const metricsRef = useRef<CellMetrics | null>(null);
  const composingRef = useRef(false);
  const justComposedRef = useRef(false);
  const dragRef = useRef<{ button: "left" | "middle" | "right"; row: number; col: number } | null>(
    null,
  );
  const wheelRef = useRef(new WheelAccumulator());
  // `[editor] bracketed_paste`; on (the default) until the settings say otherwise.
  const bracketedPasteRef = useRef(true);
  const blinkerRef = useRef<CursorBlinker | null>(null);

  const report = reporter(onError);

  useEffect(() => {
    const container = containerRef.current;
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d") as DrawContext | null | undefined;
    const overlay = overlayRef.current;
    const overlayCtx = overlay?.getContext("2d") as OverlayContext | null | undefined;
    if (!container || !canvas || !ctx || !overlay || !overlayCtx) {
      return;
    }
    const buffer = new GridBuffer();
    bufferRef.current = buffer;
    let metrics = measureCell(ctx, DEFAULT_FONT);
    metricsRef.current = metrics;
    applyMonoFont(DEFAULT_FONT.family);
    onFontSize?.(DEFAULT_FONT.size);
    let fontSettings: FontSettings | null = null;
    let iconFallbacks: string[] = [];
    const colors = themeColors(canvas);
    let requested = { cols: 0, rows: 0 };
    let active = true;
    const report = reporter(onError);

    const requestResize = () => {
      const size = gridSizeFor(container.clientWidth, container.clientHeight, metrics);
      if (!active || !size || (size.cols === requested.cols && size.rows === requested.rows)) {
        return;
      }
      requested = size;
      backend.resize(size.cols, size.rows).catch(report("cannot resize editor"));
    };

    const remeasure = () => {
      const font = fontSpecFrom(fontSettings, iconFallbacks);
      metrics = measureCell(ctx, font);
      metricsRef.current = metrics;
      // The result grid and other monospace text use the editor's font.
      applyMonoFont(font.family);
      onFontSize?.(font.size);
    };

    // Cursor blinking and the hollow unfocused cursor. Blink phase changes and
    // focus changes redraw only the cursor cell.
    let focused = false;
    const reducedMotion =
      typeof window.matchMedia === "function"
        ? window.matchMedia("(prefers-reduced-motion: reduce)")
        : null;
    const style = () => cursorStyle(focused, blinker.visible);

    // Animated cursor (decision record 0031): drawn on the overlay canvas, as
    // the quad the animation is at; the grid canvas then draws no cursor.
    let animated = false;
    const animation = new CursorAnimation();
    let drawn: Rect | null = null;
    let cancelFrame: (() => void) | null = null;
    const paintOverlay = () => {
      const now = performance.now();
      drawn = renderCursorOverlay(
        overlayCtx,
        buffer,
        metrics,
        colors,
        window.devicePixelRatio || 1,
        style(),
        animated ? animation.at(now) : null,
        drawn,
      );
      if (animated && !animation.settled(now) && cancelFrame === null) {
        cancelFrame = nextFrame(() => {
          cancelFrame = null;
          paintOverlay();
        });
      }
    };
    /** Points the animation at the cursor; `jump` skips animating there. */
    const followCursor = (jump: boolean) => {
      if (!animated) {
        return;
      }
      const moves = focused && !reducedMotion?.matches && !jump;
      animation.moveTo(cursorRect(buffer, metrics, !focused), performance.now(), moves);
      paintOverlay();
    };
    const gridStyle = () => (animated ? "hidden" : style());
    const drawCursor = () => {
      if (animated) {
        paintOverlay();
        return;
      }
      renderCursor(ctx, buffer, metrics, colors, window.devicePixelRatio || 1, style());
    };
    const blinker = new CursorBlinker(drawCursor);
    blinkerRef.current = blinker;
    const updateBlink = () =>
      blinker.configure(
        buffer.cursor.blink,
        focused && !document.hidden && !reducedMotion?.matches && buffer.cursor.visible,
      );
    const setFocused = (value: boolean) => {
      focused = value;
      updateBlink();
      drawCursor();
      followCursor(true);
    };
    const onFocus = () => setFocused(true);
    const onBlur = () => setFocused(false);

    const draw = (damage: ReturnType<GridBuffer["apply"]>) => {
      const ratio = window.devicePixelRatio || 1;
      if (damage.all) {
        const size = gridPixelSize(buffer, metrics);
        canvas.width = Math.ceil(size.width * ratio);
        canvas.height = Math.ceil(size.height * ratio);
        canvas.style.width = `${size.width}px`;
        canvas.style.height = `${size.height}px`;
        // Resizing clears the overlay.
        overlay.width = canvas.width;
        overlay.height = canvas.height;
        overlay.style.width = canvas.style.width;
        overlay.style.height = canvas.style.height;
        drawn = null;
        // Fill the area around the grid with Neovim's background.
        container.style.background = backgroundColor(buffer, colors);
      }
      render(ctx, buffer, damage, metrics, colors, ratio, gridStyle());
      // A new cell size or grid jumps; everything else animates.
      followCursor(damage.all === true);
      const input = inputRef.current;
      if (input) {
        input.style.left = `${buffer.cursor.col * metrics.width}px`;
        input.style.top = `${buffer.cursor.row * metrics.height}px`;
      }
    };

    /** A new font: new cell size, so redraw everything and fit the grid again. */
    const refont = () => {
      remeasure();
      draw({ all: true });
      requestResize();
    };

    const onFrame = (frame: GridFrame) => {
      if (!active) {
        return;
      }
      if (frame.font) {
        fontSettings = frame.font;
        remeasure();
      }
      const previousCursor = buffer.cursor;
      const damage = buffer.apply(frame);
      updateBlink();
      if (restartsBlink(previousCursor, buffer.cursor)) {
        blinker.restart();
      }
      // A new font means a new cell size: everything moves.
      draw(frame.font ? { all: true } : damage);
      if (frame.font) {
        requestResize();
      }
    };

    backend.attach(onFrame).then(requestResize).catch(report("cannot attach editor"));
    backend
      .settings?.()
      .then((settings) => {
        if (!active) {
          return;
        }
        bracketedPasteRef.current = settings.bracketedPaste;
        if (settings.cursorAnimation !== "smear") {
          return;
        }
        animated = true;
        draw({ all: true });
      })
      .catch(report("cannot read editor settings"));
    backend
      .fontFallbacks()
      .then((families) => {
        if (!active || families.length === 0) {
          return;
        }
        iconFallbacks = families;
        refont();
      })
      .catch(report("cannot detect icon fonts"));
    // Measured with a fallback until the bundled font has loaded.
    backend
      .loadFont?.()
      .then((loaded) => {
        if (active && loaded) {
          refont();
        }
      })
      .catch(report("cannot load the editor font"));
    const observer = new ResizeObserver(requestResize);
    observer.observe(container);
    const input = inputRef.current;
    input?.addEventListener("focus", onFocus);
    input?.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", updateBlink);
    reducedMotion?.addEventListener("change", updateBlink);
    const focus = () => inputRef.current?.focus();
    window.addEventListener(FOCUS_EDITOR_EVENT, focus);
    focus();
    // The input may already have focus (e.g. React re-running this effect in
    // StrictMode): then no focus event follows, so take the state as it is.
    setFocused(input !== null && document.activeElement === input && document.hasFocus());
    return () => {
      active = false;
      cancelFrame?.();
      blinker.dispose();
      observer.disconnect();
      input?.removeEventListener("focus", onFocus);
      input?.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", updateBlink);
      reducedMotion?.removeEventListener("change", updateBlink);
      window.removeEventListener(FOCUS_EDITOR_EVENT, focus);
    };
  }, [backend, onError, onFontSize]);

  const send = (keys: string) => {
    // Keep the cursor solid while typing.
    blinkerRef.current?.restart();
    backend.input(keys).catch(report("cannot send input"));
  };

  const paste = (source: PasteSource) => {
    blinkerRef.current?.restart();
    backend.paste(source).catch(report("cannot paste"));
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    justComposedRef.current = false;
    const key = {
      key: event.key,
      code: event.code,
      ctrlKey: event.ctrlKey,
      altKey: event.altKey,
      metaKey: event.metaKey,
      shiftKey: event.shiftKey,
      altGraph: event.getModifierState?.("AltGraph"),
      isComposing: event.nativeEvent.isComposing || composingRef.current,
    };
    if (bracketedPasteRef.current && isPasteShortcut(key, isMac)) {
      event.preventDefault();
      paste("clipboard");
      return;
    }
    const keys = toNvimKey(key, isMac);
    if (keys === null) {
      // Dead keys and IME: the text arrives via composition / input events.
      // macOS menu shortcuts (Cmd+Q): not prevented, so the menu gets them.
      return;
    }
    event.preventDefault();
    send(keys);
  };

  const onCompositionStart = () => {
    composingRef.current = true;
  };

  const onCompositionEnd = (event: CompositionEvent<HTMLTextAreaElement>) => {
    composingRef.current = false;
    justComposedRef.current = true;
    event.currentTarget.value = "";
    if (event.data) {
      send(escapeText(event.data));
    }
  };

  /** Text the browser inserted itself (e.g. dead-key results). */
  const onInput = (event: FormEvent<HTMLTextAreaElement>) => {
    const native = event.nativeEvent as InputEvent;
    if (composingRef.current || native.isComposing) {
      return;
    }
    const text = event.currentTarget.value;
    event.currentTarget.value = "";
    if (justComposedRef.current) {
      // Some engines insert the composed text again after compositionend.
      justComposedRef.current = false;
      return;
    }
    if (text) {
      send(escapeText(text));
    }
  };

  const cellOf = (event: { clientX: number; clientY: number }) => {
    const canvas = canvasRef.current;
    const metrics = metricsRef.current;
    if (!canvas || !metrics) {
      return null;
    }
    const rect = canvas.getBoundingClientRect();
    return cellAt(event.clientX - rect.left, event.clientY - rect.top, metrics, bufferRef.current);
  };

  const mouse = (input: MouseInput) => {
    backend.mouse(input).catch(report("cannot send mouse event"));
  };

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    inputRef.current?.focus();
    if (bracketedPasteRef.current && isPrimaryPaste(event, isMac)) {
      // Pasted at the cursor, like a terminal; Neovim never sees the click.
      paste("primary");
      return;
    }
    const button = buttonName(event.button);
    const cell = cellOf(event);
    if (!button || !cell) {
      return;
    }
    dragRef.current = { button, ...cell };
    mouse({ button, action: "press", modifier: modifierString(event), ...cell });
    try {
      // Keep receiving moves/release when the pointer leaves the pane mid-drag.
      event.currentTarget.setPointerCapture(event.pointerId);
    } catch {
      // Not an active pointer (e.g. synthetic events): dragging still works inside.
    }
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    const cell = cellOf(event);
    if (!drag || !cell || (cell.row === drag.row && cell.col === drag.col)) {
      return;
    }
    dragRef.current = { ...drag, ...cell };
    mouse({ button: drag.button, action: "drag", modifier: modifierString(event), ...cell });
  };

  const onPointerUp = (event: PointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag) {
      return;
    }
    dragRef.current = null;
    const cell = cellOf(event) ?? drag;
    mouse({ button: drag.button, action: "release", modifier: modifierString(event), ...cell });
  };

  const onWheel = (event: WheelEvent<HTMLDivElement>) => {
    const metrics = metricsRef.current;
    const cell = cellOf(event);
    if (!metrics || !cell) {
      return;
    }
    const modifier = modifierString(event);
    for (const action of wheelRef.current.add(event.nativeEvent, metrics)) {
      mouse({ button: "wheel", action, modifier, ...cell });
    }
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: pointer input goes to Neovim; keyboard input arrives through the textarea
    <div
      ref={containerRef}
      className={styles.canvas}
      data-testid="editor-container"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onWheel={onWheel}
      onContextMenu={(event) => event.preventDefault()}
    >
      <canvas ref={canvasRef} data-testid="editor-canvas" />
      <canvas ref={overlayRef} className={styles.cursor} data-testid="editor-cursor" />
      <textarea
        data-pane-target=""
        ref={inputRef}
        className={styles.input}
        aria-label="Editor input"
        autoCapitalize="off"
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        onKeyDown={onKeyDown}
        onCompositionStart={onCompositionStart}
        onCompositionEnd={onCompositionEnd}
        onInput={onInput}
      />
    </div>
  );
}
