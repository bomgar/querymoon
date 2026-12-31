import { useState } from "react";
import { type ActiveBuffer, type EditorStatus, restartEditor } from "../backend";
import { describeError } from "../errorForwarding";
import { Pane } from "../layout/Pane";
import { ConnectionHeader } from "../session/ConnectionHeader";
import type { SessionBackend } from "../session/useSessionState";
import { SettingsButton } from "../settings/SettingsButton";
import { type EditorBackend, EditorCanvas } from "./EditorCanvas";
import styles from "./EditorPane.module.css";

function readyDetail(
  status: Extract<EditorStatus, { state: "ready" }>,
  active: ActiveBuffer | undefined,
): string {
  const flag =
    status.querymoonFlag === null
      ? "g:querymoon unknown"
      : `g:querymoon = ${String(status.querymoonFlag)}`;
  const neovim = `Neovim ${status.version} · ${status.nvimPath} · ${flag}`;
  if (!active?.path) {
    return neovim;
  }
  const connection = active.connectionId ? `connection: ${active.connectionId}` : "no connection";
  return `${connection} · ${neovim}`;
}

/** Shows why Neovim is not running, with a button to start it again. */
function Stopped({
  title,
  message,
  action,
  alert,
  onRestart,
}: {
  title: string;
  message: string;
  action: string;
  alert: boolean;
  onRestart: () => Promise<void>;
}) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const restart = () => {
    setPending(true);
    setError(null);
    onRestart()
      .catch((err: unknown) => setError(describeError(err)))
      .finally(() => setPending(false));
  };
  return (
    <div className={alert ? styles.error : styles.stopped} role={alert ? "alert" : "status"}>
      <strong>{title}</strong>
      <p>{message}</p>
      <button type="button" onClick={restart} disabled={pending}>
        {action}
      </button>
      {error && <p className={styles.stoppedError}>{error}</p>}
    </div>
  );
}

/** The editor pane: the Neovim grid once running, otherwise its status. */
export function EditorPane({
  status,
  active,
  backend,
  sessionBackend,
  onRestart = restartEditor,
  onFontSize,
}: {
  status: EditorStatus;
  /** The buffer shown in Neovim, to display its connection. */
  active?: ActiveBuffer;
  backend?: EditorBackend;
  /** Session states for the connection header above the editor. */
  sessionBackend?: SessionBackend;
  onRestart?: () => Promise<void>;
  onFontSize?: (px: number) => void;
}) {
  return (
    <Pane
      pane="editor"
      title="Editor"
      actions={<SettingsButton />}
      detail={
        status.state === "ready"
          ? readyDetail(status, active)
          : status.state === "prompt"
            ? "Neovim is waiting at a prompt while starting"
            : undefined
      }
    >
      {status.state === "starting" && <p className="placeholder">Starting Neovim…</p>}
      {status.state === "failed" && (
        <Stopped
          title="Neovim could not be started"
          message={status.message}
          action="Try again"
          alert
          onRestart={onRestart}
        />
      )}
      {status.state === "exited" && (
        <Stopped
          title={status.crashed ? "Neovim crashed" : "Neovim was closed"}
          message={status.message}
          action="Restart Neovim"
          alert={status.crashed}
          onRestart={onRestart}
        />
      )}
      {/* At a startup prompt the grid is shown so it can be answered; the same
          tree as when ready, so the canvas stays mounted. */}
      {(status.state === "ready" || status.state === "prompt") && (
        <div className={styles.stack}>
          <ConnectionHeader
            connectionId={status.state === "ready" ? (active?.connectionId ?? null) : null}
            backend={sessionBackend}
          />
          <div className={styles.stackBody}>
            <EditorCanvas backend={backend} onFontSize={onFontSize} />
          </div>
        </div>
      )}
    </Pane>
  );
}
