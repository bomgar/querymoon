import { useMemo, useState } from "react";
import {
  type ActiveBuffer,
  deleteConnection,
  newSqlFile,
  openFile,
  setDefaultSchema,
} from "../backend";
import { focusEditor } from "../editor/focus";
import { describeError } from "../errorForwarding";
import { Pane } from "../layout/Pane";
import { useTransactionGuard } from "../session/TransactionGuard";
import { ConnectionTree } from "../tree/ConnectionTree";
import { defaultTreeBackend, type TreeBackend, useConnectionTree } from "../tree/useConnectionTree";
import { useTreeSearch } from "../tree/useTreeSearch";
import { ConfirmDelete } from "./ConfirmDelete";
import {
  type ConnectionBackend,
  ConnectionDialog,
  defaultConnectionBackend,
} from "./ConnectionDialog";
import { NewSqlFileDialog } from "./NewSqlFileDialog";

type Dialog =
  | { kind: "create" }
  | { kind: "edit"; id: string }
  | { kind: "delete"; id: string }
  | { kind: "newFile"; id: string }
  | null;

export type FileBackend = {
  open: (path: string) => Promise<void>;
  create: (id: string, name: string) => Promise<string>;
};

const defaultFileBackend: FileBackend = { open: openFile, create: newSqlFile };

/** Why a save or delete did not happen: the open transaction was kept. */
export const NOT_DONE = "Not done: the open transaction was kept (commit or roll it back first)";

/** The Connections pane: tree, "new" button and the connection dialogs. */
export function ConnectionsPane({
  treeBackend = defaultTreeBackend,
  connectionBackend = defaultConnectionBackend,
  fileBackend = defaultFileBackend,
  remove = deleteConnection,
  changeDefaultSchema = setDefaultSchema,
  active,
}: {
  treeBackend?: TreeBackend;
  connectionBackend?: ConnectionBackend;
  fileBackend?: FileBackend;
  remove?: (id: string) => Promise<void>;
  changeDefaultSchema?: (id: string, schema: string | null) => Promise<void>;
  active?: ActiveBuffer;
}) {
  const plainTree = useConnectionTree(treeBackend);
  const search = useTreeSearch(plainTree, treeBackend);
  const guard = useTransactionGuard();
  const [error, setError] = useState<string | null>(null);
  // Disconnecting, switching the database, saving and deleting end the session:
  // open transactions are settled first (or the action is called off).
  const tree = {
    ...plainTree,
    disconnect: (id: string) => {
      guard([id], "disconnecting").then((go) => go && plainTree.disconnect(id));
    },
    switchDatabase: (id: string, database: string) => {
      setError(null);
      return guard([id], "switching the database").then((go) =>
        go
          ? plainTree
              .switchDatabase(id, database)
              .catch((err: unknown) => setError(describeError(err)))
          : undefined,
      );
    },
  };
  const guardedConnections = useMemo<ConnectionBackend>(
    () => ({
      ...connectionBackend,
      save: (id, create, config, password) =>
        (create ? Promise.resolve(true) : guard([id], "saving the connection")).then((go) =>
          go
            ? connectionBackend.save(id, create, config, password)
            : Promise.reject(new Error(NOT_DONE)),
        ),
    }),
    [connectionBackend, guard],
  );
  const guardedRemove = (id: string) =>
    guard([id], "deleting the connection").then((go) =>
      go ? remove(id) : Promise.reject(new Error(NOT_DONE)),
    );
  const [dialog, setDialog] = useState<Dialog>(null);

  const close = () => setDialog(null);
  const done = () => {
    setDialog(null);
    tree.reload();
  };
  const open = (path: string) => {
    setError(null);
    fileBackend.open(path).then(focusEditor, (err: unknown) => setError(describeError(err)));
  };
  return (
    <Pane
      title="Connections"
      detail={
        <button
          type="button"
          className="pane-button"
          aria-label="New connection"
          title="New connection"
          onClick={() => setDialog({ kind: "create" })}
        >
          +
        </button>
      }
    >
      {error && (
        <div className="pane-error" role="alert">
          <span>{error}</span>
          <button
            type="button"
            className="pane-button"
            aria-label="Dismiss"
            onClick={() => setError(null)}
          >
            ×
          </button>
        </div>
      )}
      <ConnectionTree
        tree={tree}
        active={active}
        search={search}
        actions={{
          onNew: () => setDialog({ kind: "create" }),
          onEdit: (id) => setDialog({ kind: "edit", id }),
          onDelete: (id) => setDialog({ kind: "delete", id }),
          onOpenFile: open,
          onNewFile: (id) => setDialog({ kind: "newFile", id }),
          onSetDefaultSchema: (id, schema) => {
            setError(null);
            changeDefaultSchema(id, schema).then(
              () => tree.refreshConnection(id),
              (err: unknown) => setError(describeError(err)),
            );
          },
        }}
      />
      {dialog?.kind === "create" && (
        <ConnectionDialog backend={guardedConnections} onClose={close} onSaved={done} />
      )}
      {dialog?.kind === "edit" && (
        <ConnectionDialog
          editId={dialog.id}
          backend={guardedConnections}
          onClose={close}
          onSaved={(id) => {
            tree.refreshConnection(id);
            done();
          }}
        />
      )}
      {dialog?.kind === "delete" && (
        <ConfirmDelete id={dialog.id} remove={guardedRemove} onClose={close} onDeleted={done} />
      )}
      {dialog?.kind === "newFile" && (
        <NewSqlFileDialog
          connectionId={dialog.id}
          create={fileBackend.create}
          onClose={close}
          onCreated={(path) => {
            done();
            open(path);
          }}
        />
      )}
    </Pane>
  );
}
