import { SqlFileNameDialog } from "./SqlFileNameDialog";

/** Asks for a file name and creates an empty SQL file for a connection. */
export function NewSqlFileDialog({
  connectionId,
  create,
  onClose,
  onCreated,
}: {
  connectionId: string;
  create: (id: string, name: string) => Promise<string>;
  onClose: () => void;
  /** Called with the new file's path. */
  onCreated: (path: string) => void;
}) {
  return (
    <SqlFileNameDialog
      title={`New SQL file in ${connectionId}`}
      hint={`Created in connections/${connectionId}/sql/ and opened in the editor.`}
      action="Create"
      submit={(name) => create(connectionId, name)}
      onClose={onClose}
      onDone={onCreated}
    />
  );
}
