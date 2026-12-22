import { describe, expect, it } from "vitest";
import { scrollParent, subtreeScroll } from "./scroll";

describe("subtreeScroll", () => {
  const view = { top: 100, bottom: 300 };

  it("does not scroll when the subtree is visible", () => {
    expect(subtreeScroll(view, { top: 120, bottom: 280 })).toBe(0);
  });

  it("scrolls the end of the subtree into view", () => {
    expect(subtreeScroll(view, { top: 250, bottom: 340 })).toBe(40);
  });

  it("keeps the expanded node at the top when the subtree is taller than the view", () => {
    expect(subtreeScroll(view, { top: 250, bottom: 900 })).toBe(150);
  });

  it("scrolls up to the node when it is above the view", () => {
    expect(subtreeScroll(view, { top: 80, bottom: 200 })).toBe(-20);
  });
});

describe("scrollParent", () => {
  it("finds the nearest scrolling ancestor", () => {
    const outer = document.createElement("div");
    outer.style.overflowY = "auto";
    const middle = document.createElement("div");
    const inner = document.createElement("div");
    outer.append(middle);
    middle.append(inner);
    document.body.append(outer);
    expect(scrollParent(inner)).toBe(outer);
    outer.remove();
  });

  it("is null without one", () => {
    const lone = document.createElement("div");
    document.body.append(lone);
    expect(scrollParent(lone)).toBeNull();
    lone.remove();
  });
});
