import { useEffect, useState } from "react";
import {
  cancelPasswordCommand,
  onPasswordCommand,
  type PasswordCommand,
  type PasswordCommandEvent,
  runningPasswordCommands,
} from "../backend";
import { formatCommand } from "./command";
import { Modal } from "./Modal";

/** Where running password commands are reported (the backend; a fake in tests). */
export type CommandSource = {
  subscribe: (handler: (event: PasswordCommandEvent) => void) => Promise<() => void>;
  running: () => Promise<PasswordCommand[]>;
  cancel: (runId: number) => Promise<void>;
};

const backendSource: CommandSource = {
  subscribe: onPasswordCommand,
  running: runningPasswordCommands,
  cancel: cancelPasswordCommand,
};

/** Commands that finish sooner are not shown. */
export const SHOW_AFTER_MS = 500;

function Waiting({ run, onCancel }: { run: PasswordCommand; onCancel: () => void }) {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setShown(true), SHOW_AFTER_MS);
    return () => clearTimeout(timer);
  }, []);
  if (!shown) {
    return null;
  }
  return (
    <Modal title={`Waiting for the password of ${run.label}`} onClose={onCancel} unprompted>
      <p role="status">The password command is running. It may ask you to log in elsewhere.</p>
      <p className="form-hint">{formatCommand(run.command)}</p>
      <div className="modal-actions">
        <span className="modal-actions-spacer" />
        <button type="button" onClick={onCancel}>
          Cancel
        </button>
      </div>
    </Modal>
  );
}

/**
 * Shows password commands that take a while, one at a time (decision record
 * 0050). Any action may have started them, also a run in Neovim.
 */
export function PasswordCommands({ source = backendSource }: { source?: CommandSource }) {
  const [runs, setRuns] = useState<PasswordCommand[]>([]);
  useEffect(() => {
    let active = true;
    let unsubscribe: (() => void) | undefined;
    // The list of running commands may arrive after one of them finished.
    const finished = new Set<number>();
    const add = (added: PasswordCommand[]) =>
      setRuns((current) => [
        ...current,
        ...added.filter(
          (run) => !finished.has(run.runId) && !current.some((r) => r.runId === run.runId),
        ),
      ]);
    source
      .subscribe((event) => {
        if (event.state === "started") {
          add([event]);
        } else {
          finished.add(event.runId);
          setRuns((current) => current.filter((run) => run.runId !== event.runId));
        }
      })
      .then((unlisten) => {
        if (active) {
          unsubscribe = unlisten;
        } else {
          unlisten();
        }
      })
      .catch(() => {});
    source
      .running()
      .then((running) => active && add(running))
      .catch(() => {});
    return () => {
      active = false;
      unsubscribe?.();
    };
  }, [source]);
  const run = runs[0];
  if (!run) {
    return null;
  }
  // The backend reports a cancelled run as finished, which removes it.
  const cancel = () => void source.cancel(run.runId).catch(() => {});
  return <Waiting key={run.runId} run={run} onCancel={cancel} />;
}
