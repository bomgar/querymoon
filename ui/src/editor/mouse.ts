import type { MouseInput } from "../backend";
import type { CellMetrics } from "./renderer";

type Modifiers = { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean };

/** DOM mouse button number → Neovim button name. */
export function buttonName(button: number): "left" | "middle" | "right" | null {
  return button === 0 ? "left" : button === 1 ? "middle" : button === 2 ? "right" : null;
}

/** Modifier letters for `nvim_input_mouse`, e.g. "CS". */
export function modifierString(e: Modifiers): string {
  return `${e.ctrlKey ? "C" : ""}${e.shiftKey ? "S" : ""}${e.altKey ? "A" : ""}${e.metaKey ? "D" : ""}`;
}

/** The grid cell under a point (pixels relative to the grid), clamped to the grid. */
export function cellAt(
  x: number,
  y: number,
  m: CellMetrics,
  grid: { width: number; height: number },
): { row: number; col: number } {
  const clamp = (n: number, max: number) => Math.max(0, Math.min(max - 1, n));
  return {
    row: clamp(Math.floor(y / m.height), grid.height),
    col: clamp(Math.floor(x / m.width), grid.width),
  };
}

type WheelAction = Extract<MouseInput["action"], "up" | "down" | "left" | "right">;

/** Most wheel steps sent for one event (protects against huge deltas). */
const MAX_STEPS = 20;
/** Lines per page for page-based wheel deltas. */
const LINES_PER_PAGE = 20;

// WebKit reports a discrete notch as 120 wheel units even when the pixel
// distance varies with the viewport. The native event uses the opposite sign.
const UNITS_PER_NOTCH = 120;

type WheelDelta = Pick<WheelEvent, "deltaX" | "deltaY" | "deltaMode"> & {
  readonly wheelDeltaY?: number;
};

/**
 * Turns wheel deltas into whole scroll steps. Trackpads send many small pixel
 * deltas; they are accumulated until they add up to a cell.
 */
export class WheelAccumulator {
  private x = 0;
  private y = 0;

  add(e: WheelDelta, m: CellMetrics): WheelAction[] {
    const [dx, dy] =
      e.deltaMode === 1
        ? [e.deltaX, e.deltaY]
        : e.deltaMode === 2
          ? [e.deltaX * LINES_PER_PAGE, e.deltaY * LINES_PER_PAGE]
          : [e.deltaX / m.width, e.deltaY / m.height];
    this.x += dx;
    const stepsX = Math.trunc(this.x);
    const notches = -(e.wheelDeltaY ?? 0) / UNITS_PER_NOTCH;
    let stepsY: number;
    if (e.deltaMode === 0 && notches && Number.isInteger(notches)) {
      // A partial trackpad gesture must not swallow a notch in the other direction.
      stepsY = notches;
      this.y = 0;
    } else {
      this.y += dy;
      stepsY = Math.trunc(this.y);
      this.y -= stepsY;
    }
    this.x -= stepsX;
    const repeat = (n: number, action: WheelAction) =>
      Array.from({ length: Math.min(MAX_STEPS, Math.abs(n)) }, () => action);
    return [
      ...repeat(stepsY, stepsY > 0 ? "down" : "up"),
      ...repeat(stepsX, stepsX > 0 ? "right" : "left"),
    ];
  }
}

/**
 * Whether a pointer press is the terminal's middle-click paste (the primary
 * selection). Linux only: macOS has no primary selection.
 */
export function isPrimaryPaste(e: Modifiers & { button: number }, isMac = false): boolean {
  return !isMac && e.button === 1 && !e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey;
}
