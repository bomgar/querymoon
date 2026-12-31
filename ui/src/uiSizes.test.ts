import { render } from "@testing-library/react";
import { createElement, useLayoutEffect } from "react";
import { expect, it } from "vitest";
import { uiSizes, useUiSizes } from "./uiSizes";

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

const root = document.createElement("div");
const seen: string[] = [];

function Rows({ mono }: { mono: number }) {
  useLayoutEffect(() => {
    void mono; // Runs when the size changes.
    seen.push(root.style.getPropertyValue("--grid-row-height"));
  }, [mono]);
  return null;
}

function Parent({ mono }: { mono: number }) {
  useUiSizes(9.75, mono, root);
  return createElement(Rows, { mono });
}

it("sets the CSS variables before layout effects of the content run", () => {
  const { rerender } = render(createElement(Parent, { mono: 13 }));
  rerender(createElement(Parent, { mono: 26 }));
  expect(seen).toEqual(["22px", "44px"]);
});
