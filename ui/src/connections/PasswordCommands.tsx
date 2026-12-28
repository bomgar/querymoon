import { useEffect, useState } from "react";
import {
  approvePasswordCommand,
  cancelPasswordCommand,
  onPasswordCommand,
  type PasswordCommand,
  type PasswordCommandEvent,
  runningPasswordCommands,
} from "../backend";
import { formatCommand } from "./command";
import { Modal } from "./Modal";
import styles from "./PasswordCommands.module.css";

/** Where running password commands are reported (the backend; a fake in tests). */
export type CommandSource = {
  subscribe: (handler: (event: PasswordCommandEvent) => void) => Promise<() => void>;
  running: () => Promise<PasswordCommand[]>;
  approve: (runId: number) => Promise<void>;
  cancel: (runId: number) => Promise<void>;
};

const backendSource: CommandSource = {
  subscribe: onPasswordCommand,
  running: runningPasswordCommands,
  approve: approvePasswordCommand,
  cancel: cancelPasswordCommand,
};

// Quote each argument and make everything invisible but plain spaces visible,
// so a program cannot pass for another one. U+2800 is a blank braille pattern.
function display(value: string | string[]) {
  return JSON.stringify(value).replace(
    /(?! )[\p{Default_Ignorable_Code_Point}\p{C}\p{Z}⠀]/gu,
    (char) => `\\u{${char.codePointAt(0)?.toString(16)}}`,
  );
}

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
 * 0051). Any action may have started them, also a run in Neovim.
 */
export function PasswordCommands({ source = backendSource }: { source?: CommandSource }) {
  const [runs, setRuns] = useState<PasswordCommand[]>([]);
  useEffect(() => {
    let active = true;
    let unsubscribe: (() => void) | undefined;
    // The list of running commands may arrive after one of them finished.
    const finished = new Set<number>();
    const add = (added: PasswordCommand[]) =>
      setRuns((current) => {
        const next = new Map(current.map((run) => [run.runId, run]));
        for (const run of added) {
          // A late snapshot cannot undo approval.
          if (!finished.has(run.runId) && next.get(run.runId)?.needsApproval !== false) {
            next.set(run.runId, run);
          }
        }
        return [...next.values()];
      });
    source
      .subscribe((event) => {
        if (!active) return;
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
          return source.running().then((running) => {
            if (active) add(running);
          });
        } else {
          unlisten();
        }
      })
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
  if (run.needsApproval) {
    return (
      <Modal key={run.runId} title="Allow password command?" onClose={cancel} unprompted>
        <p>
          This program runs with your permissions and sends its output as the database password.
          Only allow it if you trust the command and its working directory.
        </p>
        <div className={styles.details}>
          <p>
            Connection <code>{display(run.label)}</code>
          </p>
          <p>
            Server <code>{display(run.server)}</code>
          </p>
          <p>
            SSL mode <code>{run.sslMode}</code>
          </p>
          <p>
            Directory <code>{display(run.directory)}</code>
          </p>
          <p>Program and arguments</p>
          <pre>{display(run.command)}</pre>
        </div>
        <div className="modal-actions">
          <button type="button" onClick={cancel}>
            Cancel
          </button>
          <button type="button" onClick={() => void source.approve(run.runId).catch(() => {})}>
            Allow until quit
          </button>
        </div>
      </Modal>
    );
  }
  return <Waiting key={run.runId} run={run} onCancel={cancel} />;
}
