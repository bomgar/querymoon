import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { fakeSessionBackend, sessionState } from "../test/sessionBackend";
import { LOST_HINT } from "./ConnectionHeader";
import {
  type TransactionGuard,
  TransactionGuardProvider,
  useTransactionGuard,
} from "./TransactionGuard";
import { type QuitSource, useQuitGuard } from "./useQuitGuard";
import type { SessionBackend } from "./useSessionState";

/** Exposes the provider's guard to the test. */
function Capture({ into }: { into: (guard: TransactionGuard) => void }) {
  into(useTransactionGuard());
  return null;
}

function setup(backend: SessionBackend) {
  let guard: TransactionGuard = () => Promise.resolve(false);
  render(
    <TransactionGuardProvider backend={backend}>
      <Capture
        into={(g) => {
          guard = g;
        }}
      />
    </TransactionGuardProvider>,
  );
  return (ids: string[], action = "disconnecting") => {
    let result: Promise<boolean> = Promise.resolve(false);
    act(() => {
      result = guard(ids, action);
    });
    return result;
  };
}

describe("transaction guard", () => {
  it("goes ahead without a provider", async () => {
    let guard: TransactionGuard = () => Promise.resolve(false);
    render(
      <Capture
        into={(g) => {
          guard = g;
        }}
      />,
    );
    await expect(guard(["pg"], "quitting")).resolves.toBe(true);
  });

  it("goes ahead at once without open transactions, or when states are unknown", async () => {
    const ask = setup(fakeSessionBackend().backend);
    await expect(ask(["pg"])).resolves.toBe(true);
    expect(screen.queryByRole("dialog")).toBeNull();
    const broken = setup({
      ...fakeSessionBackend().backend,
      get: () => Promise.reject("gone"),
    });
    await expect(broken(["pg"])).resolves.toBe(true);
  });

  it("asks, then commits or rolls back before going ahead", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "active" })]);
    const ask = setup(fake.backend);
    const committed = ask(["pg"]);
    const dialog = await screen.findByRole("dialog", { name: "Open transaction on Local PG" });
    expect(dialog).toHaveTextContent("Before disconnecting, commit or roll back the transaction");
    fireEvent.click(screen.getByRole("button", { name: "Commit" }));
    await expect(committed).resolves.toBe(true);
    expect(fake.calls).toEqual(["commit pg"]);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    fake.push("pg", { transaction: "active" });
    const rolledBack = ask(["pg"]);
    fireEvent.click(await screen.findByRole("button", { name: "Rollback" }));
    await expect(rolledBack).resolves.toBe(true);
    expect(fake.calls).toEqual(["commit pg", "rollback pg"]);
  });

  it("calls the action off when cancelled", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "active" })]);
    const ask = setup(fake.backend);
    const cancelled = ask(["pg"]);
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    await expect(cancelled).resolves.toBe(false);
    expect(fake.calls).toEqual([]);
  });

  it("stays open with the error when ending fails", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "active" })]);
    fake.failEnd("database is locked");
    const ask = setup(fake.backend);
    const result = ask(["pg"]);
    fireEvent.click(await screen.findByRole("button", { name: "Commit" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("database is locked");
    fake.failEnd(null);
    fireEvent.click(screen.getByRole("button", { name: "Rollback" }));
    await expect(result).resolves.toBe(true);
  });

  it("lists several sessions and offers no commit when one failed", async () => {
    const fake = fakeSessionBackend([
      sessionState({ transaction: "active" }),
      sessionState({ connectionId: "lite", label: "Lite", transaction: "failed" }),
      sessionState({ connectionId: "idle", label: "Idle" }),
    ]);
    const ask = setup(fake.backend);
    const result = ask(["pg", "lite", "idle"], "quitting");
    const dialog = await screen.findByRole("dialog", { name: "Open transactions" });
    expect(dialog).toHaveTextContent("Before quitting");
    expect(dialog).toHaveTextContent("Local PG");
    expect(dialog).toHaveTextContent("Lite (failed)");
    expect(dialog).not.toHaveTextContent("Idle");
    expect(screen.getByRole("button", { name: "Commit" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Rollback" }));
    await expect(result).resolves.toBe(true);
    expect(fake.calls).toEqual(["rollback pg", "rollback lite"]);
  });

  it("offers only rollback for a lost transaction", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "lost" })]);
    const ask = setup(fake.backend);
    const result = ask(["pg"], "quitting");
    await screen.findByRole("dialog");
    expect(screen.getByText(/lost transaction/)).toBeInTheDocument();
    const commit = screen.getByRole("button", { name: "Commit" });
    expect(commit).toBeDisabled();
    expect(commit).toHaveAttribute("title", LOST_HINT);
    fireEvent.click(screen.getByRole("button", { name: "Rollback" }));
    await expect(result).resolves.toBe(true);
    expect(fake.calls).toEqual(["rollback pg"]);
  });

  it("a newer question replaces an unanswered one", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "failed" })]);
    const ask = setup(fake.backend);
    const first = ask(["pg"]);
    await screen.findByRole("dialog");
    expect(screen.getByText(/failed transaction/)).toBeInTheDocument();
    const second = ask(["pg"], "quitting");
    await expect(first).resolves.toBe(false);
    fireEvent.keyDown(document, { key: "Escape" });
    await expect(second).resolves.toBe(false);
  });
});

function QuitHarness({ source }: { source: QuitSource }) {
  useQuitGuard(useTransactionGuard(), source);
  return null;
}

describe("quit guard", () => {
  function quitSource() {
    let handler: (sessions: ReturnType<typeof sessionState>[]) => void = () => {};
    const quit = vi.fn(() => Promise.resolve());
    let unsubscribed = false;
    const source: QuitSource = {
      subscribe: (h) => {
        handler = h;
        return Promise.resolve(() => {
          unsubscribed = true;
        });
      },
      quit,
    };
    return {
      source,
      quit,
      request: (sessions: ReturnType<typeof sessionState>[]) => act(() => handler(sessions)),
      unsubscribed: () => unsubscribed,
    };
  }

  it("asks about open transactions, then quits", async () => {
    const fake = fakeSessionBackend([sessionState({ transaction: "active" })]);
    const quit = quitSource();
    const { unmount } = render(
      <TransactionGuardProvider backend={fake.backend}>
        <QuitHarness source={quit.source} />
      </TransactionGuardProvider>,
    );
    await waitFor(() => expect(quit.unsubscribed()).toBe(false));
    quit.request([sessionState({ transaction: "active" })]);
    expect(await screen.findByRole("dialog")).toHaveTextContent("Before quitting");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(quit.quit).not.toHaveBeenCalled();

    quit.request([sessionState({ transaction: "active" })]);
    fireEvent.click(await screen.findByRole("button", { name: "Commit" }));
    await waitFor(() => expect(quit.quit).toHaveBeenCalledTimes(1));
    expect(fake.calls).toEqual(["commit pg"]);
    unmount();
    expect(quit.unsubscribed()).toBe(true);
  });

  it("unsubscribes when unmounted before subscribing finished", async () => {
    let finish: (unlisten: () => void) => void = () => {};
    let unsubscribed = false;
    const source: QuitSource = {
      subscribe: () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
      quit: () => Promise.resolve(),
    };
    const { unmount } = render(<QuitHarness source={source} />);
    unmount();
    finish(() => {
      unsubscribed = true;
    });
    await waitFor(() => expect(unsubscribed).toBe(true));
  });
});
