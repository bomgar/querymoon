import { expect, it } from "vitest";
import { isInView, keepPosition, scrollToSpan } from "./scrollSpan";

it("scrolls a span into view", () => {
  expect(scrollToSpan(500, 100, 0, 300)).toBe(300);
  expect(scrollToSpan(50, 100, 200, 300)).toBe(50);
  expect(scrollToSpan(250, 100, 200, 300)).toBe(200);
});

it("tells whether a whole span is visible", () => {
  expect(isInView(200, 100, 200, 100)).toBe(true);
  expect(isInView(199, 100, 200, 300)).toBe(false);
  expect(isInView(450, 100, 200, 300)).toBe(false);
});

it("keeps the same part of the same item at the start of the view", () => {
  // The second item keeps its size, like a column the user resized.
  expect(keepPosition([100, 50, 100], [200, 50, 200], 0)).toBe(0);
  expect(keepPosition([100, 50, 100], [200, 50, 200], 50)).toBe(100);
  expect(keepPosition([100, 50, 100], [200, 50, 200], 125)).toBe(225);
  expect(keepPosition([100, 50, 100], [200, 50, 200], 300)).toBe(450);
});
