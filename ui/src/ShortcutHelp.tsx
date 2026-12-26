import { IconQuestionMark } from "@tabler/icons-react";
import { useContext, useState } from "react";
import { Modal } from "./connections/Modal";
import { PaneBindings } from "./layout/PaneNavigation";
import { keys } from "./panelKeys";
import { isMac } from "./platform";
import styles from "./ShortcutHelp.module.css";
import { shortcutLabel } from "./tree/shortcuts";

type View = "Connections" | "Result grid" | "Execution plan" | "Raw plan";
type Binding = [string, string];

function Group({ title, bindings }: { title: string; bindings: Binding[] }) {
  return (
    <>
      <h3 className={styles.group}>{title}</h3>
      <dl className={styles.list}>
        {bindings.map(([action, key]) => (
          <div key={action}>
            <dt>{action}</dt>
            <dd>
              <kbd>{key}</kbd>
            </dd>
          </div>
        ))}
      </dl>
    </>
  );
}

export function useShortcutHelp(
  view: View,
  { editable = false, hasTree = true }: { editable?: boolean; hasTree?: boolean } = {},
) {
  const panes = useContext(PaneBindings);
  const [open, setOpen] = useState(false);
  const show = () => setOpen(true);
  const tree = view === "Connections";
  const grid = view === "Result grid";
  const raw = view === "Raw plan";
  const title = `${view} shortcuts`;
  const copy = shortcutLabel("copy", isMac);
  const actions: Binding[] = [];
  if (!raw)
    actions.push(
      [tree ? "Activate item" : grid ? "Show row" : "Toggle branch", `${keys.Enter} · Enter`],
      [
        tree ? "Copy file or object name" : grid ? "Copy selection" : "Copy node",
        tree || grid ? `${keys.copy} · ${copy}` : keys.copy,
      ],
    );
  if (tree || editable) actions.push(["Context menu", `${keys.ContextMenu} · Shift+F10 · Menu`]);
  if (grid) actions.push(["Close row details", "Escape"]);
  if (!tree && !grid && hasTree) actions.push(["Switch tree and raw plan", "r"]);
  actions.push(["Show shortcuts", keys.help], ["Dismiss shortcuts", "Escape"]);
  return {
    show,
    button: (
      <>
        <button
          type="button"
          className={tree ? "pane-button" : "toolbar-button"}
          aria-label={title}
          title={`${title} (?)`}
          onClick={show}
        >
          <IconQuestionMark size={12} aria-hidden="true" />
        </button>
        {open && (
          <Modal title={title} onClose={() => setOpen(false)}>
            {!raw && (
              <Group
                title="Navigation"
                bindings={[
                  ["Down and up", `${keys.ArrowDown} ${keys.ArrowUp} · ↓ ↑`],
                  [
                    grid ? "Left and right" : "Collapse or parent, expand or child",
                    `${keys.ArrowLeft} ${keys.ArrowRight} · ← →`,
                  ],
                  ["First and last row", `${keys.Home} ${keys.End} · Home End`],
                  ["Half page down and up", `${keys.down} ${keys.up}`],
                ]}
              />
            )}
            <Group title="Actions" bindings={actions} />
            {panes && (
              <Group
                title="Pane focus"
                bindings={[
                  ["Left to connections", panes.left || "Disabled"],
                  ["Down to results", panes.down || "Disabled"],
                  ["Up to editor", panes.up || "Disabled"],
                  ["Return from connections", panes.right || "Disabled"],
                  ["Previous pane", panes.previous || "Disabled"],
                ]}
              />
            )}
            {tree && (
              <>
                <Group
                  title="Search"
                  bindings={[
                    ["Focus search", "/ · Ctrl+F"],
                    ["Next match", "Ctrl+N · Enter · F3"],
                    ["Previous match", "Ctrl+P · Shift+Enter · Shift+F3"],
                    ["Return to tree", "↓"],
                    ["Clear and return", "Escape"],
                  ]}
                />
                <Group
                  title="SQL files"
                  bindings={[
                    ["Cut", shortcutLabel("cut", isMac)],
                    ["Paste", shortcutLabel("paste", isMac)],
                    ["Rename", shortcutLabel("rename", isMac)],
                    ["Delete", isMac ? "Delete · ⌘⌫" : "Delete"],
                  ]}
                />
              </>
            )}
            {grid && (
              <Group
                title="Selection"
                bindings={[
                  ["First and last column", "0 $"],
                  ["Extend by row", "J K · Shift+↓ Shift+↑"],
                ]}
              />
            )}
            {editable && (
              <Group
                title="Edit cells"
                bindings={[
                  ["Edit, set NULL, revert", "i x u"],
                  ["Keep or cancel", "Enter · Escape"],
                  ["Keep and move", "Tab · Shift+Tab"],
                  ["Insert line break", "Shift+Enter"],
                ]}
              />
            )}
            {view === "Execution plan" && (
              <Group title="Branches" bindings={[["Collapse and expand all", "zM zR"]]} />
            )}
            <button type="button" onClick={() => setOpen(false)}>
              Close
            </button>
          </Modal>
        )}
      </>
    ),
  };
}
