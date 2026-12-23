import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";
import grid from "../results/ResultGrid.module.css";
import tree from "../tree/ConnectionTree.module.css";

// jsdom does no layout and has no ResizeObserver; components that observe size
// (e.g. react-resizable-panels) only need it to exist.
if (!("ResizeObserver" in globalThis)) {
  class ResizeObserverStub {
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  globalThis.ResizeObserver = ResizeObserverStub as unknown as typeof ResizeObserver;
}

// jsdom has no PointerEvent; without it fireEvent.pointer* creates plain Events
// that lack button and coordinates.
if (!("PointerEvent" in globalThis)) {
  class PointerEventStub extends MouseEvent {
    readonly pointerId: number;
    constructor(type: string, init: PointerEventInit = {}) {
      super(type, init);
      this.pointerId = init.pointerId ?? 1;
    }
  }
  globalThis.PointerEvent = PointerEventStub as unknown as typeof PointerEvent;
}

afterEach(() => {
  cleanup();
});

// Give virtualized lists a viewport in jsdom, which has no layout or scrolling.
Object.defineProperty(HTMLElement.prototype, "clientHeight", {
  configurable: true,
  get() {
    return this.matches(`.${tree.tree}, .${grid.grid}`) ? 400 : 0;
  },
});
HTMLElement.prototype.scrollTo = function (options: ScrollToOptions | number = {}, y?: number) {
  this.scrollTop = typeof options === "number" ? (y ?? 0) : (options.top ?? 0);
};
