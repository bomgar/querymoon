import { expect, it } from "vitest";
import { uiSizes } from "./uiSizes";

it("keeps the stylesheet sizes and scales rows in whole pixels", () => {
  expect(uiSizes(9.75, 13)).toEqual({ scale: 1, rowHeight: 22, monoScale: 1, gridRowHeight: 22 });
  expect(uiSizes(11, 16).rowHeight).toBe(25);
  expect(uiSizes(7.5, 16).rowHeight).toBe(17);
  expect(uiSizes(18, 16).rowHeight).toBe(41);
});

it("fits result rows to the larger of the editor's and the UI's text", () => {
  expect(uiSizes(11, 16).gridRowHeight).toBe(27);
  expect(uiSizes(18, 16).gridRowHeight).toBe(41);
});
