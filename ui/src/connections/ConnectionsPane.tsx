import { IconPlus, IconX } from "@tabler/icons-react";
import { useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import {
  type ActiveBuffer,
  appendDdl,
  copyDdl,
  copyObjectName,
  copySqlFile,
  type DdlObject,
  deleteConnection,
  deleteSqlFile,
  duplicateSqlFile,
  newDdlFile,
  newSqlFile,
  openFile,
  type PasteFile,
  type PastePlan,
  pasteSqlFile,
  renameSqlFile,
  setDefaultSchema,
  showDdl,
  sqlFileModified,
  sqlFilesPastePlan,
} from "../backend";
import { focusEditor } from "../editor/focus";
import { describeError } from "../errorForwarding";
import { Pane } from "../layout/Pane";
import { useShortcutHelp } from "../ShortcutHelp";
import { useTransactionGuard } from "../session/TransactionGuard";
import { ConnectionTree } from "../tree/ConnectionTree";
import { defaultTreeBackend, type TreeBackend, useConnectionTree } from "../tree/useConnectionTree";
import { useTreeSearch } from "../tree/useTreeSearch";
import { ConfirmDelete } from "./ConfirmDelete";
import { ConfirmDeleteSqlFile } from "./ConfirmDeleteSqlFile";
import {
  type ConnectionBackend,
  ConnectionDialog,
  defaultConnectionBackend,
} from "./ConnectionDialog";
import styles from "./ConnectionsPane.module.css";
import { NewSqlFileDialog } from "./NewSqlFileDialog";
import { type PasteOne, pasteFreeFiles } from "./paste";
import { SqlFileNameDialog, stem } from "./SqlFileNameDialog";

type Dialog =
  | { kind: "create" }
  | { kind: "edit"; id: string }
  | { kind: "delete"; id: string }
  | { kind: "newFile"; id: string }
  | { kind: "renameFile" | "duplicateFile" | "deleteFile"; id: string; name: string }
  | { kind: "ddlFile"; id: string; object: DdlObject }
  /** Pasted files whose names are taken, named one after another. */
  | { kind: "pasteFiles"; id: string; queue: PasteFile[] }
  | null;

export type FileBackend = {
  open: (path: string) => Promise<void>;
  create: (id: string, name: string) => Promise<string>;
  rename: (id: string, name: string, newName: string) => Promise<string>;
  duplicate: (id: string, name: string, newName: string) => Promise<string>;
  isModified: (id: string, name: string) => Promise<boolean>;
  remove: (id: string, name: string) => Promise<void>;
  /** Puts a file on the system clipboard; `cut`: pasting moves it. */
  copy: (id: string, name: string, cut: boolean) => Promise<void>;
  pastePlan: (id: string) => Promise<PastePlan>;
  paste: PasteOne;
};

const defaultFileBackend: FileBackend = {
  open: openFile,
  create: newSqlFile,
  rename: renameSqlFile,
  duplicate: duplicateSqlFile,
  isModified: sqlFileModified,
  remove: deleteSqlFile,
  copy: copySqlFile,
  pastePlan: sqlFilesPastePlan,
  paste: pasteSqlFile,
};

/** The DDL of a tree object (decision record 0040). */
export type DdlBackend = {
  show: (id: string, object: DdlObject) => Promise<void>;
  copy: (id: string, object: DdlObject) => Promise<void>;
  /** Resolves to the new file's path. */
  newFile: (id: string, object: DdlObject, name: string) => Promise<string>;
  /** Resolves to the file's path. */
  append: (id: string, object: DdlObject, name: string) => Promise<string>;
};

const defaultDdlBackend: DdlBackend = {
  show: showDdl,
  copy: copyDdl,
  newFile: newDdlFile,
  append: appendDdl,
};

/** Why a save or delete did not happen: the open transaction was kept. */
export const NOT_DONE = "Not done: the open transaction was kept (commit or roll it back first)";

/** The Connections pane: tree, "new" button and the connection dialogs. */
export function ConnectionsPane({
  treeBackend = defaultTreeBackend,
  connectionBackend = defaultConnectionBackend,
  fileBackend = defaultFileBackend,
  ddlBackend = defaultDdlBackend,
  remove = deleteConnection,
  changeDefaultSchema = setDefaultSchema,
  copyName = copyObjectName,
  active,
}: {
  treeBackend?: TreeBackend;
  connectionBackend?: ConnectionBackend;
  fileBackend?: FileBackend;
  ddlBackend?: DdlBackend;
  remove?: (id: string) => Promise<void>;
  changeDefaultSchema?: (id: string, schema: string | null) => Promise<void>;
  /** Copies a database object's name (quoted as its connection needs). */
  copyName?: (id: string, name: string) => Promise<void>;
  active?: ActiveBuffer;
}) {
  const help = useShortcutHelp("Connections");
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
  const failed = (err: unknown) => setError(describeError(err));
  // One paste at a time: a second one would plan with files the first is
  // still pasting (false clashes, a cut file already moved).
  const pasting = useRef(false);
  const pasteFiles = async (id: string) => {
    if (pasting.current) {
      return;
    }
    pasting.current = true;
    setError(null);
    try {
      const plan = await fileBackend.pastePlan(id);
      const { toName, problems } = await pasteFreeFiles(id, plan, fileBackend.paste);
      setError(problems.length > 0 ? problems.join("\n") : null);
      if (toName.length > 0) {
        setDialog({ kind: "pasteFiles", id, queue: toName });
      }
      if (plan.files.length > toName.length) {
        tree.reload();
      }
    } catch (err) {
      failed(err);
    } finally {
      pasting.current = false;
    }
  };
  /** The next file to name after one was pasted or skipped. */
  const nextPaste = (id: string, queue: PasteFile[]) => {
    const rest = queue.slice(1);
    if (rest.length > 0) {
      setDialog({ kind: "pasteFiles", id, queue: rest });
      tree.reload();
    } else {
      done();
    }
  };
  const open = (path: string) => {
    setError(null);
    fileBackend.open(path).then(focusEditor, (err: unknown) => setError(describeError(err)));
  };
  const openCreated = (path: string) => {
    // Release the dialog's focus trap before even a fast open can focus Neovim.
    flushSync(done);
    open(path);
  };
  /** Runs an action, showing its failure above the tree. */
  const report = (action: Promise<unknown>, then?: () => void) => {
    setError(null);
    action.then(then, (err: unknown) => setError(describeError(err)));
  };
  return (
    <Pane
      pane="tree"
      title="Connections"
      detail={
        <>
          {help.button}{" "}
          <button
            type="button"
            className="pane-button"
            aria-label="New connection"
            title="New connection"
            onClick={() => setDialog({ kind: "create" })}
          >
            <IconPlus size={12} aria-hidden="true" />
          </button>
        </>
      }
    >
      {error && (
        <div className={styles.error} role="alert">
          <span>{error}</span>
          <button
            type="button"
            className="pane-button"
            aria-label="Dismiss"
            onClick={() => setError(null)}
          >
            <IconX size={12} aria-hidden="true" />
          </button>
        </div>
      )}
      <ConnectionTree
        onHelp={help.show}
        tree={tree}
        active={active}
        search={search}
        actions={{
          onNew: () => setDialog({ kind: "create" }),
          onEdit: (id) => setDialog({ kind: "edit", id }),
          onDelete: (id) => setDialog({ kind: "delete", id }),
          onOpenFile: open,
          onNewFile: (id) => setDialog({ kind: "newFile", id }),
          onRenameFile: (id, name) => setDialog({ kind: "renameFile", id, name }),
          onDuplicateFile: (id, name) => setDialog({ kind: "duplicateFile", id, name }),
          onDeleteFile: (id, name) => setDialog({ kind: "deleteFile", id, name }),
          onCopyFile: (id, name, cut) => {
            setError(null);
            fileBackend.copy(id, name, cut).catch(failed);
          },
          onPasteFiles: (id) => void pasteFiles(id),
          onCopyName: (id, name) => {
            setError(null);
            copyName(id, name).catch(failed);
          },
          onSetDefaultSchema: (id, schema) => {
            setError(null);
            changeDefaultSchema(id, schema).then(
              () => tree.refreshConnection(id),
              (err: unknown) => setError(describeError(err)),
            );
          },
          onShowDdl: (id, object) => report(ddlBackend.show(id, object), focusEditor),
          onCopyDdl: (id, object) => report(ddlBackend.copy(id, object)),
          onNewDdlFile: (id, object) => setDialog({ kind: "ddlFile", id, object }),
          onAppendDdl: (id, object, name) => {
            setError(null);
            ddlBackend
              .append(id, object, name)
              .then(open, (err: unknown) => setError(describeError(err)));
          },
          sqlFiles: (id) =>
            treeBackend
              .children({ kind: "sqlFolder", connectionId: id })
              .then((nodes) => nodes.flatMap((n) => (n.kind === "sqlFile" ? [n.name] : []))),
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
          onCreated={openCreated}
        />
      )}
      {dialog?.kind === "renameFile" && (
        <SqlFileNameDialog
          title={`Rename ${dialog.name}`}
          hint="An open buffer takes the new name and keeps unsaved changes."
          initial={dialog.name}
          action="Rename"
          submit={(name) => fileBackend.rename(dialog.id, dialog.name, name)}
          onClose={close}
          onDone={done}
        />
      )}
      {dialog?.kind === "duplicateFile" && (
        <SqlFileNameDialog
          title={`Duplicate ${dialog.name}`}
          hint="Copies the saved file and opens the copy in the editor."
          initial={`${stem(dialog.name)}-copy.sql`}
          action="Duplicate"
          submit={(name) => fileBackend.duplicate(dialog.id, dialog.name, name)}
          onClose={close}
          onDone={openCreated}
        />
      )}
      {dialog?.kind === "ddlFile" && (
        <SqlFileNameDialog
          title={`Save the DDL of ${dialog.object.name}`}
          hint={`Created in connections/${dialog.id}/sql/ and opened in the editor.`}
          initial={`${dialog.object.name}.sql`}
          action="Save"
          submit={(name) => ddlBackend.newFile(dialog.id, dialog.object, name)}
          onClose={close}
          onDone={openCreated}
        />
      )}
      {dialog?.kind === "pasteFiles" && dialog.queue[0] && (
        <PasteNameDialog
          key={dialog.queue[0].source}
          file={dialog.queue[0]}
          paste={(name) => {
            const file = dialog.queue[0] as PasteFile;
            return fileBackend.paste(dialog.id, file.source, name);
          }}
          onNext={() => nextPaste(dialog.id, dialog.queue)}
        />
      )}
      {dialog?.kind === "deleteFile" && (
        <ConfirmDeleteSqlFile
          connectionId={dialog.id}
          name={dialog.name}
          isModified={fileBackend.isModified}
          remove={fileBackend.remove}
          onClose={close}
          onDeleted={done}
        />
      )}
    </Pane>
  );
}

/** Asks for another name for a pasted file whose name is taken; Cancel skips it. */
function PasteNameDialog({
  file,
  paste,
  onNext,
}: {
  file: PasteFile;
  paste: (name: string) => Promise<string>;
  onNext: () => void;
}) {
  const verb = file.cut ? "Move" : "Paste";
  return (
    <SqlFileNameDialog
      title={`${verb} ${file.name}`}
      hint={`${file.name} already exists here. Cancel skips this file.`}
      initial={file.suggestion}
      action={verb}
      submit={paste}
      onClose={onNext}
      onDone={onNext}
    />
  );
}
