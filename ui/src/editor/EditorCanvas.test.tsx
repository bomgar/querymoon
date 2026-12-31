import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GridFrame, MouseInput, PasteSource } from "../backend";
import { fakeContext, texts } from "../test/fakeCanvas";
import { textFrame } from "../test/frames";
import { type EditorBackend, EditorCanvas } from "./EditorCanvas";
import { focusEditor } from "./focus";

let ctx: ReturnType<typeof fakeContext>;
let paneSize = { width: 0, height: 0 };
let resizeCallbacks: (() => void)[] = [];

beforeEach(() => {
  ctx = fakeContext();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
    () => ctx as unknown as CanvasRenderingContext2D,
  );
  paneSize = { width: 0, height: 0 };
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(() => paneSize.width);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(() => paneSize.height);
  resizeCallbacks = [];
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(callback: () => void) {
        resizeCallbacks.push(callback);
      }
      observe() {}
      disconnect() {}
    },
  );
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function fakeBackend() {
  let onFrame: ((frame: GridFrame) => void) | undefined;
  const input = vi.fn<(keys: string) => Promise<void>>().mockResolvedValue(undefined);
  const resize = vi
    .fn<(cols: number, rows: number) => Promise<void>>()
    .mockResolvedValue(undefined);
  const mouse = vi.fn<(event: MouseInput) => Promise<void>>().mockResolvedValue(undefined);
  const paste = vi.fn<(source: PasteSource) => Promise<void>>().mockResolvedValue(undefined);
  let resolveFallbacks: (families: string[]) => void = () => {};
  let resolveFont: (loaded: boolean) => void = () => {};
  const backend: EditorBackend = {
    attach: (handler) => {
      onFrame = handler;
      return Promise.resolve();
    },
    input,
    resize,
    mouse,
    paste,
    fontFallbacks: () =>
      new Promise((resolve) => {
        resolveFallbacks = resolve;
      }),
    loadFont: () =>
      new Promise((resolve) => {
        resolveFont = resolve;
      }),
  };
  return {
    backend,
    input,
    resize,
    mouse,
    paste,
    push: (frame: GridFrame) => onFrame?.(frame),
    fallbacks: (families: string[]) => resolveFallbacks(families),
    fontLoaded: (loaded: boolean) => resolveFont(loaded),
  };
}

describe("EditorCanvas", () => {
  it("draws frames, sizes the canvas and follows Neovim's background", async () => {
    const fake = fakeBackend();
    render(<EditorCanvas backend={fake.backend} />);
    act(() => fake.push(textFrame(["hello", "world"])));
    expect(texts(ctx.calls)).toEqual(expect.arrayContaining(["hello", "world"]));
    const canvas = screen.getByTestId("editor-canvas") as HTMLCanvasElement;
    expect(canvas.style.width).toBe("40px");
    act(() =>
      fake.push(
        textFrame(["hello"], {
          defaultColors: { foreground: 1, background: 0x102030, special: null },
        }),
      ),
    );
    expect(screen.getByTestId("editor-container").style.background).toBe("rgb(16, 32, 48)");
    await waitFor(() => expect(screen.getByLabelText("Editor input")).toHaveFocus());
  });

  it("takes focus when asked", () => {
    const fake = fakeBackend();
    render(<EditorCanvas backend={fake.backend} />);
    const input = screen.getByLabelText("Editor input");
    input.blur();
    act(() => focusEditor());
    expect(input).toHaveFocus();
  });

  it("moves the hidden input to the cursor for IME placement", () => {
    const fake = fakeBackend();
    render(<EditorCanvas backend={fake.backend} />);
    act(() => fake.push(textFrame(["abc", "def"], { cursor: { row: 1, col: 2 } })));
    const input = screen.getByLabelText("Editor input");
    expect(input.style.left).toBe("16px");
    expect(input.style.top).toBe("21px");
  });

  it("stays attached when re-rendered with the same backend (#135)", async () => {
    paneSize = { width: 800, height: 420 };
    const fake = fakeBackend();
    const attach = vi.fn(fake.backend.attach);
    const backend = { ...fake.backend, attach };
    const { rerender } = render(<EditorCanvas backend={backend} />);
    await waitFor(() => expect(fake.resize).toHaveBeenCalledTimes(1));
    rerender(<EditorCanvas backend={backend} />);
    rerender(<EditorCanvas backend={backend} />);
    expect(attach).toHaveBeenCalledTimes(1);
    expect(fake.resize).toHaveBeenCalledTimes(1);
  });

  describe("sizing", () => {
    it("requests a grid size that fits the pane once attached", async () => {
      paneSize = { width: 800, height: 420 };
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      await waitFor(() => expect(fake.resize).toHaveBeenCalledWith(100, 20));
    });

    it("re-requests on pane resize only when the cell count changes", async () => {
      paneSize = { width: 800, height: 420 };
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      await waitFor(() => expect(fake.resize).toHaveBeenCalledTimes(1));
      paneSize = { width: 805, height: 425 };
      act(() => {
        for (const cb of resizeCallbacks) cb();
      });
      expect(fake.resize).toHaveBeenCalledTimes(1);
      paneSize = { width: 400, height: 420 };
      act(() => {
        for (const cb of resizeCallbacks) cb();
      });
      expect(fake.resize).toHaveBeenLastCalledWith(50, 20);
    });

    it("skips sizing while the pane has no size", async () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      await act(async () => {});
      expect(fake.resize).not.toHaveBeenCalled();
    });

    it("re-measures and resizes when Neovim's font changes", async () => {
      paneSize = { width: 800, height: 420 };
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      await waitFor(() => expect(fake.resize).toHaveBeenCalledWith(100, 20));
      // h18 = 24px font → cells 32px high (fake glyphs stay 8px wide).
      act(() =>
        fake.push(
          textFrame(["x"], { reset: false, font: { families: ["Mono"], size: 18, linespace: 0 } }),
        ),
      );
      expect(fake.resize).toHaveBeenLastCalledWith(100, 13);
      expect(ctx.font).toContain('"Mono"');
    });
  });

  describe("icon fonts", () => {
    it("appends detected icon fonts to the font list and redraws", async () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      act(() =>
        fake.push(
          textFrame(["ab"], { font: { families: ["JetBrains Mono"], size: 12, linespace: 0 } }),
        ),
      );
      ctx.calls.length = 0;
      await act(async () => fake.fallbacks(["FiraCode Nerd Font Mono"]));
      expect(ctx.font).toContain('"JetBrains Mono", "FiraCode Nerd Font Mono"');
      expect(texts(ctx.calls)).toContain("ab");
    });

    it("ignores an empty result", async () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      act(() => fake.push(textFrame(["ab"])));
      ctx.calls.length = 0;
      await act(async () => fake.fallbacks([]));
      expect(ctx.calls).toEqual([]);
    });
  });

  describe("bundled font", () => {
    it("re-measures and redraws once the bundled font has loaded", async () => {
      paneSize = { width: 800, height: 420 };
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      await waitFor(() => expect(fake.resize).toHaveBeenCalledWith(100, 20));
      act(() => fake.push(textFrame(["ab"])));
      ctx.calls.length = 0;
      fake.resize.mockClear();
      // The loaded font measures wider than the fallback did: 10px cells.
      ctx.measureText = (text) => ({ width: text.length * 10 });
      await act(async () => fake.fontLoaded(true));
      expect(texts(ctx.calls)).toContain("ab");
      expect(fake.resize).toHaveBeenCalledWith(80, 20);
    });

    it("keeps the fallback measurement when the font cannot load", async () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      act(() => fake.push(textFrame(["ab"])));
      ctx.calls.length = 0;
      await act(async () => fake.fontLoaded(false));
      expect(ctx.calls).toEqual([]);
    });
  });

  describe("monospace font of the app", () => {
    afterEach(() => document.documentElement.style.removeProperty("--font-mono"));

    it("shares the editor's font list, following guifont", async () => {
      const fake = fakeBackend();
      const onFontSize = vi.fn();
      render(<EditorCanvas backend={fake.backend} onFontSize={onFontSize} />);
      expect(onFontSize).toHaveBeenLastCalledWith(16);
      const mono = () => document.documentElement.style.getPropertyValue("--font-mono");
      expect(mono()).toBe('"JetBrains Mono", ui-monospace, monospace');
      act(() =>
        fake.push(textFrame(["x"], { font: { families: ["Fira Code"], size: 15, linespace: 0 } })),
      );
      expect(onFontSize).toHaveBeenLastCalledWith(20);
      expect(mono()).toBe('"Fira Code", "JetBrains Mono", ui-monospace, monospace');
      await act(async () => fake.fallbacks(["Symbols Nerd Font Mono"]));
      expect(mono()).toBe(
        '"Fira Code", "Symbols Nerd Font Mono", "JetBrains Mono", ui-monospace, monospace',
      );
    });
  });

  describe("keyboard", () => {
    it("sends translated keys and ignores bare modifiers", () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      const input = screen.getByLabelText("Editor input");
      fireEvent.keyDown(input, { key: "i" });
      fireEvent.keyDown(input, { key: "Escape" });
      fireEvent.keyDown(input, { key: "w", ctrlKey: true });
      fireEvent.keyDown(input, { key: "Shift", shiftKey: true });
      expect(fake.input.mock.calls.map((c) => c[0])).toEqual(["i", "<Esc>", "<C-w>"]);
    });

    it("pastes the clipboard on Ctrl+Shift+V and Shift+Insert instead of sending keys", () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      const input = screen.getByLabelText("Editor input");
      expect(fireEvent.keyDown(input, { key: "V", ctrlKey: true, shiftKey: true })).toBe(false);
      fireEvent.keyDown(input, { key: "Insert", shiftKey: true });
      fireEvent.keyDown(input, { key: "v", ctrlKey: true });
      expect(fake.paste.mock.calls).toEqual([["clipboard"], ["clipboard"]]);
      expect(fake.input.mock.calls.map((c) => c[0])).toEqual(["<C-v>"]);
    });

    it("sends the paste keys to Neovim when bracketed paste is off", async () => {
      const fake = fakeBackend();
      const settings = vi
        .fn()
        .mockResolvedValue({ cursorAnimation: "none", bracketedPaste: false });
      render(<EditorCanvas backend={{ ...fake.backend, settings }} />);
      await waitFor(() => expect(settings).toHaveBeenCalled());
      await act(async () => {});
      const input = screen.getByLabelText("Editor input");
      fireEvent.keyDown(input, { key: "V", ctrlKey: true, shiftKey: true });
      fireEvent.keyDown(input, { key: "Insert", shiftKey: true });
      expect(fake.paste).not.toHaveBeenCalled();
      expect(fake.input.mock.calls.map((c) => c[0])).toEqual(["<C-V>", "<S-Insert>"]);
    });

    it("sends text produced by dead keys via input events", () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      const input = screen.getByLabelText("Editor input") as HTMLTextAreaElement;
      fireEvent.keyDown(input, { key: "Dead" });
      fireEvent.input(input, { target: { value: "ê" } });
      expect(fake.input.mock.calls.map((c) => c[0])).toEqual(["ê"]);
      expect(input.value).toBe("");
    });

    it("sends IME compositions once, escaped", () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      const input = screen.getByLabelText("Editor input") as HTMLTextAreaElement;
      fireEvent.compositionStart(input);
      fireEvent.keyDown(input, { key: "a" });
      fireEvent.input(input, { target: { value: "あ" } });
      fireEvent.compositionEnd(input, { data: "<あ" });
      // Some engines repeat the text in an input event after compositionend.
      fireEvent.input(input, { target: { value: "<あ" } });
      fireEvent.compositionStart(input);
      fireEvent.compositionEnd(input, { data: "" });
      expect(fake.input.mock.calls.map((c) => c[0])).toEqual(["<lt>あ"]);
    });

    it("ignores empty input events", () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      fireEvent.input(screen.getByLabelText("Editor input"), { target: { value: "" } });
      expect(fake.input).not.toHaveBeenCalled();
    });
  });

  describe("cursor blinking", () => {
    const blink = { wait: 700, on: 250, off: 400 };

    beforeEach(() => {
      vi.useFakeTimers();
    });

    afterEach(() => {
      vi.useRealTimers();
    });

    function setupBlink() {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      act(() => fake.push(textFrame(["ab"], { cursor: { col: 1, blink } })));
      ctx.calls.length = 0;
      const input = screen.getByLabelText("Editor input");
      return { fake, input };
    }

    const advance = (ms: number) => act(() => vi.advanceTimersByTime(ms));
    const clips = () => ctx.calls.filter((c) => c.op === "clip");

    it("hides and shows only the cursor cell", () => {
      setupBlink();
      advance(699);
      expect(ctx.calls).toEqual([]);
      advance(1);
      // Cell restored (row redrawn clipped to the cell), no cursor drawn.
      expect(ctx.calls[0]).toMatchObject({ op: "clip", x: 7, w: 10 });
      expect(texts(ctx.calls)).toEqual(["ab"]);
      ctx.calls.length = 0;
      advance(400);
      expect(clips()).toHaveLength(1);
      expect(texts(ctx.calls)).toEqual(["ab", "b"]);
    });

    it("restarts the cycle on keys and cursor moves, not on other redraws", () => {
      const { fake, input } = setupBlink();
      advance(600);
      fireEvent.keyDown(input, { key: "x" });
      advance(600);
      act(() => fake.push(textFrame(["ab"], { reset: false, cursor: { col: 0, blink } })));
      advance(600);
      expect(clips()).toEqual([]);
      // A redraw without cursor changes keeps the cycle running.
      act(() => fake.push(textFrame(["ab"], { reset: false, cursor: { col: 0, blink } })));
      advance(100);
      expect(clips()).toHaveLength(1);
    });

    it("starts focused when the input already has focus (StrictMode re-runs effects)", () => {
      const fake = fakeBackend();
      render(
        <StrictMode>
          <EditorCanvas backend={fake.backend} />
        </StrictMode>,
      );
      act(() => fake.push(textFrame(["ab"], { cursor: { col: 1, blink } })));
      expect(screen.getByLabelText("Editor input")).toHaveFocus();
      const outline = ctx.calls.filter((c) => c.op === "fillRect" && (c.w === 1 || c.h === 1));
      expect(outline).toEqual([]);
      ctx.calls.length = 0;
      advance(700);
      expect(clips()).toHaveLength(1);
    });

    it("draws a hollow cursor and stops blinking while unfocused", () => {
      const { input } = setupBlink();
      act(() => input.blur());
      const outline = ctx.calls.filter((c) => c.op === "fillRect" && (c.w === 1 || c.h === 1));
      expect(outline).toHaveLength(4);
      ctx.calls.length = 0;
      advance(5000);
      expect(ctx.calls).toEqual([]);
      act(() => input.focus());
      ctx.calls.length = 0;
      advance(700);
      expect(clips()).toHaveLength(1);
    });

    it("does not blink while the document is hidden", () => {
      setupBlink();
      const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      advance(5000);
      expect(clips()).toEqual([]);
      hidden.mockReturnValue(false);
      act(() => {
        document.dispatchEvent(new Event("visibilitychange"));
      });
      advance(700);
      expect(clips()).toHaveLength(1);
    });

    it("respects prefers-reduced-motion", () => {
      const listeners: (() => void)[] = [];
      const query = {
        matches: true,
        addEventListener: (_: string, cb: () => void) => listeners.push(cb),
        removeEventListener: vi.fn(),
      };
      vi.stubGlobal("matchMedia", (q: string) => {
        expect(q).toBe("(prefers-reduced-motion: reduce)");
        return query;
      });
      setupBlink();
      advance(5000);
      expect(clips()).toEqual([]);
      query.matches = false;
      act(() => {
        for (const cb of listeners) cb();
      });
      advance(700);
      expect(clips()).toHaveLength(1);
    });

    it("does not blink in modes without blink timing", () => {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      act(() => fake.push(textFrame(["ab"], { cursor: { col: 1 } })));
      ctx.calls.length = 0;
      advance(5000);
      expect(ctx.calls).toEqual([]);
    });
  });

  describe("mouse", () => {
    function setupMouse() {
      const fake = fakeBackend();
      render(<EditorCanvas backend={fake.backend} />);
      act(() => fake.push(textFrame(["0123456789", "0123456789", "0123456789"])));
      const container = screen.getByTestId("editor-container");
      return { fake, container };
    }

    it("sends press, drag (on cell change only) and release with modifiers", () => {
      const { fake, container } = setupMouse();
      fireEvent.pointerDown(container, { button: 0, clientX: 17, clientY: 22, ctrlKey: true });
      fireEvent.pointerMove(container, { clientX: 18, clientY: 24 });
      fireEvent.pointerMove(container, { clientX: 33, clientY: 44 });
      fireEvent.pointerUp(container, { clientX: 33, clientY: 44 });
      fireEvent.pointerMove(container, { clientX: 50, clientY: 44 });
      expect(fake.mouse.mock.calls.map((c) => c[0])).toEqual([
        { button: "left", action: "press", modifier: "C", row: 1, col: 2 },
        { button: "left", action: "drag", modifier: "", row: 2, col: 4 },
        { button: "left", action: "release", modifier: "", row: 2, col: 4 },
      ]);
      expect(screen.getByLabelText("Editor input")).toHaveFocus();
    });

    it("pastes the primary selection on a plain middle click", () => {
      const { fake, container } = setupMouse();
      fireEvent.pointerDown(container, { button: 1, clientX: 17, clientY: 22 });
      fireEvent.pointerUp(container, { button: 1, clientX: 17, clientY: 22 });
      expect(fake.paste.mock.calls).toEqual([["primary"]]);
      expect(fake.mouse).not.toHaveBeenCalled();
      fireEvent.pointerDown(container, { button: 1, clientX: 17, clientY: 22, shiftKey: true });
      expect(fake.mouse.mock.calls.map((c) => c[0])).toEqual([
        { button: "middle", action: "press", modifier: "S", row: 1, col: 2 },
      ]);
    });

    it("sends middle clicks to Neovim when bracketed paste is off", async () => {
      const fake = fakeBackend();
      const settings = vi
        .fn()
        .mockResolvedValue({ cursorAnimation: "none", bracketedPaste: false });
      render(<EditorCanvas backend={{ ...fake.backend, settings }} />);
      act(() => fake.push(textFrame(["0123456789", "0123456789"])));
      await waitFor(() => expect(settings).toHaveBeenCalled());
      await act(async () => {});
      fireEvent.pointerDown(screen.getByTestId("editor-container"), {
        button: 1,
        clientX: 17,
        clientY: 22,
      });
      expect(fake.paste).not.toHaveBeenCalled();
      expect(fake.mouse.mock.calls.map((c) => c[0])).toEqual([
        { button: "middle", action: "press", modifier: "", row: 1, col: 2 },
      ]);
    });

    it("ignores unknown buttons and stray releases", () => {
      const { fake, container } = setupMouse();
      fireEvent.pointerDown(container, { button: 4, clientX: 1, clientY: 1 });
      fireEvent.pointerUp(container, { clientX: 1, clientY: 1 });
      expect(fake.mouse).not.toHaveBeenCalled();
    });

    it("forwards one step for a scaled WebKitGTK notch", () => {
      const { fake, container } = setupMouse();
      const event = new WheelEvent("wheel", { bubbles: true, deltaY: 186, clientX: 9 });
      Object.defineProperty(event, "wheelDeltaY", { value: -180 });
      fireEvent(container, event);
      expect(fake.mouse.mock.calls.map(([input]) => input)).toEqual([
        { button: "wheel", action: "down", modifier: "", row: 0, col: 1 },
      ]);
    });

    it("turns wheel deltas into scroll steps at the pointer's cell", () => {
      const { fake, container } = setupMouse();
      fireEvent.wheel(container, {
        deltaY: 3,
        deltaMode: 1,
        clientX: 9,
        clientY: 0,
        shiftKey: true,
      });
      expect(fake.mouse.mock.calls.map((c) => c[0])).toEqual(
        Array(3).fill({ button: "wheel", action: "down", modifier: "S", row: 0, col: 1 }),
      );
    });

    it("suppresses the context menu", () => {
      const { container } = setupMouse();
      expect(fireEvent.contextMenu(container)).toBe(false);
    });
  });

  it("reports attach, input, paste, resize and mouse failures", async () => {
    paneSize = { width: 800, height: 420 };
    const onError = vi.fn();
    let onFrame: ((frame: GridFrame) => void) | undefined;
    const backend: EditorBackend = {
      attach: (handler) => {
        onFrame = handler;
        return Promise.resolve();
      },
      input: () => Promise.reject("not running"),
      resize: () => Promise.reject("too big"),
      mouse: () => Promise.reject("no mouse"),
      paste: () => Promise.reject("clipboard locked"),
      fontFallbacks: () => Promise.reject("no fonts"),
      loadFont: () => Promise.reject("broken"),
    };
    render(<EditorCanvas backend={backend} onError={onError} />);
    act(() => onFrame?.(textFrame(["ab"])));
    fireEvent.keyDown(screen.getByLabelText("Editor input"), { key: "x" });
    fireEvent.keyDown(screen.getByLabelText("Editor input"), {
      key: "V",
      ctrlKey: true,
      shiftKey: true,
    });
    fireEvent.pointerDown(screen.getByTestId("editor-container"), {
      button: 0,
      clientX: 1,
      clientY: 1,
    });
    await waitFor(() => expect(onError).toHaveBeenCalledTimes(6));
    expect(onError.mock.calls.map((c) => c[0]).sort()).toEqual([
      "cannot detect icon fonts: no fonts",
      "cannot load the editor font: broken",
      "cannot paste: clipboard locked",
      "cannot resize editor: too big",
      "cannot send input: not running",
      "cannot send mouse event: no mouse",
    ]);

    const failingAttach = vi.fn();
    render(
      <EditorCanvas
        backend={{ ...backend, attach: () => Promise.reject("no channel") }}
        onError={failingAttach}
      />,
    );
    await waitFor(() =>
      expect(failingAttach).toHaveBeenCalledWith("cannot attach editor: no channel"),
    );
  });

  it("stops drawing after unmount and copes without a 2D context", () => {
    const fake = fakeBackend();
    const { unmount } = render(<EditorCanvas backend={fake.backend} />);
    unmount();
    fake.push(textFrame(["late"]));
    expect(texts(ctx.calls)).not.toContain("late");

    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const attach = vi.fn();
    render(<EditorCanvas backend={{ ...fake.backend, attach }} />);
    expect(attach).not.toHaveBeenCalled();
    // Without metrics, mouse events are ignored.
    fireEvent.pointerDown(screen.getByTestId("editor-container"), {
      button: 0,
      clientX: 1,
      clientY: 1,
    });
    fireEvent.wheel(screen.getByTestId("editor-container"), { deltaY: 3, deltaMode: 1 });
    expect(fake.mouse).not.toHaveBeenCalled();
  });

  describe("cursor animation", () => {
    function animatedEditor(cursorAnimation: "smear" | "none" = "smear") {
      const grid = fakeContext();
      const overlay = fakeContext();
      vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(function (
        this: HTMLCanvasElement,
      ) {
        return (this.dataset.testid === "editor-cursor" ? overlay : grid) as never;
      });
      const clock = { now: 0 };
      vi.spyOn(performance, "now").mockImplementation(() => clock.now);
      const frames: FrameRequestCallback[] = [];
      vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
        frames.push(callback);
        return frames.length;
      });
      const cancel = vi.fn();
      vi.stubGlobal("cancelAnimationFrame", cancel);
      const fake = fakeBackend();
      const settings = vi.fn().mockResolvedValue({ cursorAnimation });
      const view = render(<EditorCanvas backend={{ ...fake.backend, settings }} />);
      fireEvent.focus(screen.getByLabelText("Editor input"));
      const runFrames = (at: number) => {
        clock.now = at;
        act(() => {
          for (const frame of frames.splice(0)) {
            frame(at);
          }
        });
      };
      return { grid, overlay, frames, runFrames, cancel, fake, settings, view };
    }

    const fills = (calls: ReturnType<typeof fakeContext>["calls"]) =>
      calls.flatMap((c) => (c.op === "fill" ? [c.points] : []));

    it("draws the cursor on the overlay and smears it to a new position", async () => {
      const { grid, overlay, frames, runFrames, fake } = animatedEditor();
      act(() => fake.push(textFrame(["abcdef"], { cursor: { col: 0 } })));
      await waitFor(() => expect(fills(overlay.calls)).not.toHaveLength(0));
      // The grid canvas no longer draws the cursor ("a" alone).
      grid.calls.length = 0;
      overlay.calls.length = 0;
      act(() => fake.push(textFrame(["abcdef"], { reset: false, cursor: { col: 4 } })));
      expect(texts(grid.calls)).not.toContain("a");
      expect(texts(grid.calls)).not.toContain("e");
      // Starts where it was, then stretches towards the target.
      expect(fills(overlay.calls).at(-1)?.[0]).toEqual({ x: 0, y: 0 });
      expect(frames).toHaveLength(1);
      runFrames(60);
      const mid = fills(overlay.calls).at(-1);
      expect(mid?.[1]?.x).toBeGreaterThan(8);
      expect(mid?.[0]?.x).toBeLessThan(32);
      runFrames(400);
      expect(fills(overlay.calls).at(-1)?.[0]).toEqual({ x: 32, y: 0 });
      // Settled: no more frames.
      expect(frames).toHaveLength(0);
      // The overlay clears only what it drew.
      expect(overlay.calls.filter((c) => c.op === "clearRect").length).toBeGreaterThan(0);
    });

    it("jumps when unfocused and stops animating on unmount", async () => {
      const { overlay, frames, cancel, fake, view } = animatedEditor();
      act(() => fake.push(textFrame(["abcdef"], { cursor: { col: 0 } })));
      await waitFor(() => expect(fills(overlay.calls)).not.toHaveLength(0));
      act(() => fake.push(textFrame(["abcdef"], { reset: false, cursor: { col: 4 } })));
      expect(frames).toHaveLength(1);
      view.unmount();
      expect(cancel).toHaveBeenCalled();

      const second = animatedEditor();
      act(() => second.fake.push(textFrame(["abcdef"], { cursor: { col: 0 } })));
      await waitFor(() => expect(fills(second.overlay.calls)).not.toHaveLength(0));
      fireEvent.blur(screen.getAllByLabelText("Editor input").at(-1) as HTMLElement);
      second.overlay.calls.length = 0;
      act(() => second.fake.push(textFrame(["abcdef"], { reset: false, cursor: { col: 4 } })));
      expect(second.frames).toHaveLength(0);
      // Hollow outline at the new cell.
      expect(second.overlay.calls.find((c) => c.op === "fillRect")).toMatchObject({ x: 32, y: 0 });
    });

    it("leaves the cursor on the grid when animation is off", async () => {
      const { grid, overlay, fake, settings } = animatedEditor("none");
      await waitFor(() => expect(settings).toHaveBeenCalled());
      await act(async () => {});
      act(() => fake.push(textFrame(["abcdef"], { cursor: { col: 0 } })));
      expect(texts(grid.calls)).toContain("a");
      expect(fills(overlay.calls)).toHaveLength(0);
    });
  });
});
