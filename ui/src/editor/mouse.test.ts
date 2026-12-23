import { describe, expect, it } from "vitest";
import { buttonName, cellAt, isPrimaryPaste, modifierString, WheelAccumulator } from "./mouse";

const m = { width: 8, height: 20, font: "", textY: 0 };
const noMods = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };

describe("mouse helpers", () => {
  it("maps DOM buttons", () => {
    expect([0, 1, 2, 3].map(buttonName)).toEqual(["left", "middle", "right", null]);
  });

  it("builds modifier letters", () => {
    expect(modifierString(noMods)).toBe("");
    expect(modifierString({ ctrlKey: true, shiftKey: true, altKey: true, metaKey: true })).toBe(
      "CSAD",
    );
  });

  it("finds the cell under a point and clamps to the grid", () => {
    const grid = { width: 10, height: 5 };
    expect(cellAt(17, 41, m, grid)).toEqual({ row: 2, col: 2 });
    expect(cellAt(-5, -5, m, grid)).toEqual({ row: 0, col: 0 });
    expect(cellAt(1000, 1000, m, grid)).toEqual({ row: 4, col: 9 });
  });
});

describe("WheelAccumulator", () => {
  it.each([
    { deltaY: 124, wheelDeltaY: -120 },
    { deltaY: 186, wheelDeltaY: -180 },
    { deltaY: 248, wheelDeltaY: -240 },
  ])(
    "sends one step per WebKitGTK event at $wheelDeltaY wheel units",
    ({ deltaY, wheelDeltaY }) => {
      const wheel = new WheelAccumulator();
      const down = { deltaX: 0, deltaY, deltaMode: 0, wheelDeltaY };
      for (const height of [14, 24]) {
        expect(wheel.add(down, { ...m, height })).toEqual(["down"]);
        expect(wheel.add(down, { ...m, height })).toEqual(["down"]);
        expect(
          wheel.add({ ...down, deltaY: -deltaY, wheelDeltaY: -wheelDeltaY }, { ...m, height }),
        ).toEqual(["up"]);
      }
    },
  );

  it("accumulates smooth WebKit deltas without losing a subsequent opposite notch", () => {
    const wheel = new WheelAccumulator();
    const smooth = { deltaX: 0, deltaY: 12.4, deltaMode: 0, wheelDeltaY: -12 };
    expect(wheel.add(smooth, m)).toEqual([]);
    expect(wheel.add(smooth, m)).toEqual(["down"]);
    expect(wheel.add({ ...smooth, deltaY: -124, wheelDeltaY: 120 }, m)).toEqual(["up"]);
  });

  it("accumulates pixel deltas into whole cells", () => {
    const wheel = new WheelAccumulator();
    expect(wheel.add({ deltaX: 0, deltaY: 15, deltaMode: 0 }, m)).toEqual([]);
    expect(wheel.add({ deltaX: 0, deltaY: 30, deltaMode: 0 }, m)).toEqual(["down", "down"]);
    expect(wheel.add({ deltaX: -20, deltaY: -45, deltaMode: 0 }, m)).toEqual([
      "up",
      "up",
      "left",
      "left",
    ]);
  });

  it("treats line and page modes as steps and caps huge deltas", () => {
    const wheel = new WheelAccumulator();
    expect(wheel.add({ deltaX: 1, deltaY: 3, deltaMode: 1 }, m)).toEqual([
      "down",
      "down",
      "down",
      "right",
    ]);
    expect(wheel.add({ deltaX: 0, deltaY: -1, deltaMode: 2 }, m)).toHaveLength(20);
    expect(wheel.add({ deltaX: 0, deltaY: 1e6, deltaMode: 0 }, m)).toHaveLength(20);
  });
});

describe("isPrimaryPaste", () => {
  it("is a plain middle click on Linux", () => {
    expect(isPrimaryPaste({ button: 1, ...noMods })).toBe(true);
    expect(isPrimaryPaste({ button: 0, ...noMods })).toBe(false);
    expect(isPrimaryPaste({ button: 1, ...noMods, ctrlKey: true })).toBe(false);
    expect(isPrimaryPaste({ button: 1, ...noMods, shiftKey: true })).toBe(false);
    expect(isPrimaryPaste({ button: 1, ...noMods, altKey: true })).toBe(false);
    expect(isPrimaryPaste({ button: 1, ...noMods, metaKey: true })).toBe(false);
  });

  it("never applies on macOS", () => {
    expect(isPrimaryPaste({ button: 1, ...noMods }, true)).toBe(false);
  });
});
