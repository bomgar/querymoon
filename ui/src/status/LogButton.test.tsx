import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { getLogCounts, onLogCounts, openLog } from "../backend";
import { FOCUS_EDITOR_EVENT } from "../editor/focus";
import { StatusBar } from "./StatusBar";

vi.mock("../backend", () => ({
  getLogCounts: vi.fn(),
  onLogCounts: vi.fn(),
  openLog: vi.fn(),
  loadSettings: vi.fn(),
  saveSettings: vi.fn(),
  openSettingsFile: vi.fn(),
  onOpenSettings: vi.fn(() => Promise.resolve(vi.fn())),
}));

it("shows startup counts, opens from the keyboard, and tracks command resets", async () => {
  const user = userEvent.setup();
  const focus = vi.fn();
  window.addEventListener(FOCUS_EDITOR_EVENT, focus, { once: true });
  const stop = vi.fn();
  vi.mocked(onLogCounts).mockResolvedValue(stop);
  vi.mocked(getLogCounts).mockResolvedValue({ errors: 1, warnings: 3 });
  vi.mocked(openLog).mockResolvedValue();
  const view = render(<StatusBar workspace={{ status: "loading" }} />);
  const label = "1 error and 3 warnings in the log. Open log";
  const button = await screen.findByRole("button", { name: label });
  expect(button).toHaveAttribute("title", label);
  await user.tab();
  expect(button).toHaveFocus();
  await user.keyboard("{Enter}");
  expect(openLog).toHaveBeenCalledOnce();
  expect(focus).toHaveBeenCalledOnce();
  const update = vi.mocked(onLogCounts).mock.calls[0]?.[0];
  if (!update) throw new Error("Missing subscription");
  act(() => update({ errors: 0, warnings: 1 }));
  expect(button).toHaveAccessibleName("1 warning in the log. Open log");
  act(() => update({ errors: 0, warnings: 0 }));
  expect(screen.queryByRole("button", { name: /log/ })).toBeNull();
  view.unmount();
  expect(stop).toHaveBeenCalledOnce();
});

it("keeps a newer event over the initial snapshot", async () => {
  vi.mocked(onLogCounts).mockImplementation(async (handler) => {
    handler({ errors: 2, warnings: 0 });
    return vi.fn<() => void>();
  });
  vi.mocked(getLogCounts).mockResolvedValue({ errors: 0, warnings: 0 });
  render(<StatusBar workspace={{ status: "loading" }} />);
  await waitFor(() =>
    expect(screen.getByRole("button", { name: /log/ })).toHaveAccessibleName(
      "2 errors in the log. Open log",
    ),
  );
});

it("announces an open failure outside the bar, retains focus and clears the alert on retry", async () => {
  const user = userEvent.setup();
  const focus = vi.fn();
  window.addEventListener(FOCUS_EDITOR_EVENT, focus, { once: true });
  vi.mocked(onLogCounts).mockResolvedValue(vi.fn<() => void>());
  vi.mocked(getLogCounts).mockResolvedValue({ errors: 1, warnings: 0 });
  vi.mocked(openLog)
    .mockRejectedValueOnce("Neovim is not running. Log: /state/app.log")
    .mockResolvedValue();
  render(<StatusBar workspace={{ status: "loading" }} />);
  const button = await screen.findByRole("button", { name: /log/ });
  await user.tab();
  await user.keyboard("{Enter}");
  const alert = await screen.findByRole("alert");
  expect(alert).toHaveTextContent("Cannot open log: Neovim is not running. Log: /state/app.log");
  expect(screen.getByRole("contentinfo")).not.toContainElement(alert);
  expect(focus).not.toHaveBeenCalled();
  expect(button).toHaveFocus();
  await user.keyboard("{Enter}");
  expect(focus).toHaveBeenCalledOnce();
  expect(screen.queryByRole("alert")).toBeNull();
});
