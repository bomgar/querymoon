import { expect, it } from "vitest";
import { uiSizes } from "./uiSizes";

it("keeps the default sizes and scales rows in whole pixels", () => {
  expect(uiSizes(13)).toEqual({ scale: 1, rowHeight: 22 });
  expect(uiSizes(10).rowHeight).toBe(17);
  expect(uiSizes(24).rowHeight).toBe(41);
});
