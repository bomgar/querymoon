import { describe, expect, it } from "vitest";
import { subtreeScroll } from "./scroll";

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
