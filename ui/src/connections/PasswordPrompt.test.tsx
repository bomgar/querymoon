import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { PasswordRequest } from "../backend";
import { enqueue, PasswordPrompts, type PromptSource } from "./PasswordPrompt";

function request(patch: Partial<PasswordRequest> = {}): PasswordRequest {
  return {
    requestId: 1,
    connectionId: "pg",
    label: "Local",
    target: "me@localhost:5432/app",
    wrong: false,
    canSave: true,
    save: false,
    ...patch,
  };
}

function fakeSource(pending: PasswordRequest[] = []) {
  let handler: ((request: PasswordRequest) => void) | undefined;
  const unlisten = vi.fn();
  const answer = vi.fn().mockResolvedValue(undefined);
  const source: PromptSource = {
    subscribe: (h) => {
      handler = h;
      return Promise.resolve(unlisten);
    },
    pending: () => Promise.resolve(pending),
    answer,
  };
  const send = (r: PasswordRequest) => act(() => handler?.(r));
  return { source, send, answer, unlisten };
}

function password() {
  return screen.getByLabelText("Password") as HTMLInputElement;
}

describe("enqueue", () => {
  it("adds each request once", () => {
    const a = request();
    const b = request({ requestId: 2 });
    const queue = enqueue([], [a, a]);
    expect(queue).toEqual([a]);
    expect(enqueue(queue, [a])).toBe(queue);
    expect(enqueue(queue, [b, a])).toEqual([a, b]);
  });
});

describe("PasswordPrompts", () => {
  it("asks for requested passwords one at a time and answers them", async () => {
    const fake = fakeSource();
    const { unmount } = render(<PasswordPrompts source={fake.source} />);
    expect(screen.queryByRole("dialog")).toBeNull();
    fake.send(request());
    fake.send(request({ requestId: 2, connectionId: "other", label: "Other" }));
    const dialog = screen.getByRole("dialog", { name: "Password for Local" });
    expect(dialog).toHaveTextContent("me@localhost:5432/app");
    expect(dialog).toHaveTextContent("Kept in memory until querymoon quits.");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(password()).toHaveFocus();
    fireEvent.change(password(), { target: { value: "s3cret" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await screen.findByRole("dialog", { name: "Password for Other" });
    expect(fake.answer).toHaveBeenCalledWith(1, { password: "s3cret", save: false });
    // The next one starts empty; Escape cancels it. Its keys are handled once
    // its effects ran (it took focus then): the dialog itself shows earlier.
    expect(password().value).toBe("");
    await waitFor(() => expect(password()).toHaveFocus());
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(fake.answer).toHaveBeenCalledWith(2, null);
    unmount();
    expect(fake.unlisten).toHaveBeenCalled();
  });

  it("shows requests asked before it listened", async () => {
    const fake = fakeSource([request({ requestId: 7 })]);
    render(<PasswordPrompts source={fake.source} />);
    await screen.findByRole("dialog", { name: "Password for Local" });
    // The same request as an event is not shown twice.
    fake.send(request({ requestId: 7 }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(fake.answer).toHaveBeenCalledTimes(1);
  });

  it("says when the password was wrong and saves in the keychain", async () => {
    const fake = fakeSource();
    fake.answer.mockRejectedValueOnce("keychain locked");
    render(<PasswordPrompts source={fake.source} />);
    fake.send(request({ wrong: true, save: true }));
    expect(screen.getByRole("alert")).toHaveTextContent("The password was rejected");
    const save = screen.getByLabelText("Save in keychain") as HTMLInputElement;
    expect(save.checked).toBe(true);
    expect(screen.getByText(/Stored in the keychain/)).toBeInTheDocument();
    fireEvent.change(password(), { target: { value: "new" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    // A failed answer keeps the dialog open with the reason.
    expect(await screen.findByText("keychain locked")).toBeInTheDocument();
    fireEvent.click(save);
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(fake.answer).toHaveBeenLastCalledWith(1, { password: "new", save: false });
  });

  it("starts every queued prompt with fresh values", async () => {
    const fake = fakeSource();
    render(<PasswordPrompts source={fake.source} />);
    fake.send(request());
    fake.send(request({ requestId: 2, label: "Other" }));
    fake.send(request({ requestId: 3, label: "Third", save: true }));
    const save = () => screen.getByLabelText("Save in keychain") as HTMLInputElement;
    fireEvent.change(password(), { target: { value: "first" } });
    fireEvent.click(save());
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await screen.findByRole("dialog", { name: "Password for Other" });
    expect(fake.answer).toHaveBeenLastCalledWith(1, { password: "first", save: true });
    expect(password().value).toBe("");
    expect(save().checked).toBe(false);
    expect(screen.getByRole("button", { name: "Connect" })).toBeEnabled();
    fireEvent.change(password(), { target: { value: "second" } });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await screen.findByRole("dialog", { name: "Password for Third" });
    expect(fake.answer).toHaveBeenLastCalledWith(2, null);
    expect(password().value).toBe("");
    expect(save().checked).toBe(true);
  });

  it("is locked while an answer is on its way, also a cancelled one", async () => {
    const fake = fakeSource();
    render(<PasswordPrompts source={fake.source} />);
    fake.send(request());
    for (const name of ["Connect", "Cancel"]) {
      let fail: (reason: string) => void = () => {};
      fake.answer.mockReturnValueOnce(
        new Promise((_, reject) => {
          fail = reject;
        }),
      );
      const button = screen.getByRole("button", { name });
      button.focus();
      fireEvent.click(button);
      expect(screen.getByRole("button", { name: "Connect" })).toBeDisabled();
      expect(screen.getByRole("button", { name: "Cancel" })).toBeDisabled();
      expect(screen.queryByRole("alert")).toBeNull();
      await act(async () => fail(`${name} failed`));
      expect(screen.getByRole("alert")).toHaveTextContent(`${name} failed`);
      expect(button).toBeEnabled();
      expect(button).toHaveFocus();
    }
    expect(fake.answer).toHaveBeenCalledTimes(2);
  });

  it("stays locked while cancelling when an earlier answer fails", async () => {
    const fake = fakeSource();
    let fail: (reason: string) => void = () => {};
    fake.answer.mockReturnValueOnce(
      new Promise((_, reject) => {
        fail = reject;
      }),
    );
    fake.answer.mockReturnValueOnce(new Promise(() => {}));
    render(<PasswordPrompts source={fake.source} />);
    fake.send(request());
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(fake.answer).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByTestId("modal-backdrop"));
    await waitFor(() => expect(fake.answer).toHaveBeenLastCalledWith(1, null));
    await act(async () => fail("keychain locked"));
    expect(screen.getByRole("button", { name: "Connect" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Cancel" })).toBeDisabled();
  });

  it("offers no keychain for passwords typed for a test", () => {
    const fake = fakeSource();
    render(<PasswordPrompts source={fake.source} />);
    fake.send(request({ canSave: false }));
    expect(screen.queryByLabelText("Save in keychain")).toBeNull();
  });

  it("stops listening when unmounted before subscribing finished", async () => {
    const unlisten = vi.fn();
    const source: PromptSource = {
      subscribe: () => Promise.resolve(unlisten),
      pending: () => Promise.reject(new Error("no backend")),
      answer: vi.fn(),
    };
    const { unmount } = render(<PasswordPrompts source={source} />);
    unmount();
    await waitFor(() => expect(unlisten).toHaveBeenCalled());
  });
});
