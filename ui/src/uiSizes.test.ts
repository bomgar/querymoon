import { expect, it } from "vitest";
import { uiSizes } from "./uiSizes";

it("keeps the stylesheet sizes and scales rows in whole pixels", () => {
  expect(uiSizes(9.75)).toEqual({ scale: 1, rowHeight: 22 });
  expect(uiSizes(11).rowHeight).toBe(25);
  expect(uiSizes(7.5).rowHeight).toBe(17);
  expect(uiSizes(18).rowHeight).toBe(41);
});
