import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PasswordCommand, PasswordCommandEvent } from "../backend";
import { type CommandSource, PasswordCommands, SHOW_AFTER_MS } from "./PasswordCommands";

const run = (runId: number, label: string): PasswordCommand => ({
  runId,
  label,
  command: ["your-cli", "a b"],
  server: "user@db:5432",
  sslMode: "require",
  directory: "/pg",
  needsApproval: false,
});

function fakeSource(running: Promise<PasswordCommand[]> = Promise.resolve([])) {
  let handler: ((event: PasswordCommandEvent) => void) | undefined;
  const unlisten = vi.fn();
  const cancel = vi.fn().mockResolvedValue(undefined);
  const source: CommandSource = {
    subscribe: (h) => {
      handler = h;
      return Promise.resolve(unlisten);
    },
    running: () => running,
    approve: vi.fn().mockResolvedValue(undefined),
    cancel,
  };
  const start = (command: PasswordCommand) =>
    act(async () => handler?.({ state: "started", ...command }));
  const finish = (runId: number) => act(async () => handler?.({ state: "finished", runId }));
  return { source, start, finish, cancel, unlisten };
}

const wait = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

describe("PasswordCommands", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("requires explicit approval before showing the running command", async () => {
    const fake = fakeSource();
    render(<PasswordCommands source={fake.source} />);
    await fake.start({ ...run(7, "PG"), needsApproval: true });
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveFocus();
    expect(dialog).toHaveTextContent("user@db:5432");
    expect(dialog).toHaveTextContent("SSL mode require");
    expect(dialog).toHaveTextContent("/pg");
    expect(dialog).toHaveTextContent('["your-cli","a b"]');
    expect(fake.source.approve).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Allow until quit" }));
    expect(fake.source.approve).toHaveBeenCalledWith(7);
    await fake.start(run(7, "PG"));
    await wait(SHOW_AFTER_MS);
    expect(screen.getByRole("status")).toHaveTextContent("running");
    await fake.finish(7);
  });

  it.each([0x3164, 0x115f, 0x034f, 0xfe0f, 0x2028, 0x00a0, 0x200b, 0x202e, 0x2800, 0xe0041])(
    "makes the invisible character %i visible before approval",
    async (code) => {
      const fake = fakeSource();
      render(<PasswordCommands source={fake.source} />);
      const command = [`./get-token${String.fromCodePoint(code)}`, "a b"];
      await fake.start({ ...run(1, "PG"), needsApproval: true, command });
      expect(screen.getByRole("dialog")).toHaveTextContent(
        `["./get-token\\u{${code.toString(16)}}","a b"]`,
      );
    },
  );

  it("shows only commands that take a while", async () => {
    const fake = fakeSource();
    const { unmount } = render(<PasswordCommands source={fake.source} />);
    await fake.start(run(1, "Quick"));
    await wait(SHOW_AFTER_MS - 1);
    await fake.finish(1);
    await wait(SHOW_AFTER_MS);
    expect(screen.queryByRole("dialog")).toBeNull();
    await fake.start(run(2, "Slow"));
    await wait(SHOW_AFTER_MS);
    const dialog = screen.getByRole("dialog", { name: "Waiting for the password of Slow" });
    expect(dialog).toHaveTextContent("your-cli 'a b'");
    await fake.finish(2);
    expect(screen.queryByRole("dialog")).toBeNull();
    unmount();
    expect(fake.unlisten).toHaveBeenCalled();
  });

  it("cancels the shown command; the next one follows", async () => {
    const fake = fakeSource();
    render(<PasswordCommands source={fake.source} />);
    await fake.start(run(1, "First"));
    await fake.start(run(2, "Second"));
    await wait(SHOW_AFTER_MS);
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(fake.cancel).toHaveBeenCalledWith(1);
    await fake.finish(1);
    await wait(SHOW_AFTER_MS);
    expect(
      screen.getByRole("dialog", { name: "Waiting for the password of Second" }),
    ).toBeInTheDocument();
  });

  it("is not cancelled by keys meant for the editor", async () => {
    const fake = fakeSource();
    render(<PasswordCommands source={fake.source} />);
    await fake.start(run(1, "Local"));
    await wait(SHOW_AFTER_MS);
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveFocus();
    fireEvent.keyDown(dialog, { key: "Escape" });
    fireEvent.click(screen.getByTestId("modal-backdrop"));
    await wait(0);
    expect(fake.cancel).not.toHaveBeenCalled();
    expect(dialog).toHaveFocus();
    // The keyboard still reaches Cancel.
    fireEvent.keyDown(dialog, { key: "Tab" });
    expect(screen.getByRole("button", { name: "Cancel" })).toBeInTheDocument();
  });

  it("shows commands started before it listened, unless they finished", async () => {
    let list: (running: PasswordCommand[]) => void = () => {};
    const fake = fakeSource(
      new Promise((resolve) => {
        list = resolve;
      }),
    );
    render(<PasswordCommands source={fake.source} />);
    await fake.start(run(2, "Running"));
    await fake.finish(1);
    await act(async () => list([run(1, "Finished"), run(2, "Running")]));
    await wait(SHOW_AFTER_MS);
    expect(
      screen.getByRole("dialog", { name: "Waiting for the password of Running" }),
    ).toBeInTheDocument();
    await fake.finish(2);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("stops listening when unmounted before subscribing finished", async () => {
    const fake = fakeSource();
    render(<PasswordCommands source={fake.source} />).unmount();
    await wait(0);
    expect(fake.unlisten).toHaveBeenCalled();
  });
});
