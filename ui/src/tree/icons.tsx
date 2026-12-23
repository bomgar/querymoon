import type { ConstraintKind, GroupKind } from "../backend";
import styles from "./ConnectionTree.module.css";
import type { RowItem } from "./model";

const PATHS: Record<string, string> = {
  database:
    "M3 4c0-1.1 2.2-2 5-2s5 .9 5 2v8c0 1.1-2.2 2-5 2s-5-.9-5-2V4zm0 0c0 1.1 2.2 2 5 2s5-.9 5-2M3 8c0 1.1 2.2 2 5 2s5-.9 5-2",
  folder: "M2 4h4l1.5 1.5H14v7H2z",
  file: "M4 2h5l3 3v9H4zM9 2v3h3",
  schema: "M3 3h4v4H3zM9 9h4v4H9zM5 7v4h4",
  table: "M2 3h12v10H2zM2 6.5h12M6 6.5V13",
  view: "M1.5 8s2.5-4.5 6.5-4.5S14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8zM8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4z",
  // A view kept as a table: the eye in a box.
  materializedView:
    "M2 3h12v10H2zM4 8s1.6-2.5 4-2.5S12 8 12 8s-1.6 2.5-4 2.5S4 8 4 8zM8 9a1 1 0 1 0 0-2 1 1 0 0 0 0 2z",
  // An italic f.
  function: "M11.5 2.5c-1.7-.6-3.2 0-3.5 1.8L6.5 12c-.3 1.8-1.8 2.4-3.5 1.8M5 6.5h5.5",
  // Steps run in order.
  procedure: "M3 3.5h4M5 6.5h5M7 9.5h6M3 12.5h4",
  sequence: "M6.5 2.5l-1.5 11M11 2.5l-1.5 11M3 6h10.5M2.5 10H13",
  trigger: "M9.5 1.5 4 9h4l-1.5 5.5L12 7H8z",
  // A column of cells under a header (the header is filled, see FILLS).
  column: "M5 2h6v12H5zM5 5h6M5 8h6M5 11h6",
  index: "M3 3h10M3 6.5h7M3 10h4M12 6v7m-2-2 2 2 2-2",
  key: "M6 9a3 3 0 1 1 2.8-4H14v2h-1.5v2H11V7H8.8A3 3 0 0 1 6 9z",
  link: "M7 9.5a2.5 2.5 0 0 0 3.5 0l2.5-2.5a2.5 2.5 0 0 0-3.5-3.5L8.5 4.5M9 6.5a2.5 2.5 0 0 0-3.5 0L3 9a2.5 2.5 0 0 0 3.5 3.5l1-1",
  unique: "M3 3h10v10H3zM7 6l1.5-1v6",
  check: "M3 3h10v10H3zM5.5 8l2 2 3-4",
  info: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12zM8 7v4M8 5v.5",
};

/** Parts of icons drawn filled (in the icon's color, lighter) under the strokes. */
const FILLS: Record<string, string> = {
  column: "M5 2h6v3H5z",
};

const CONSTRAINT_ICONS: Record<ConstraintKind, string> = {
  primaryKey: "key",
  foreignKey: "link",
  unique: "unique",
  check: "check",
  exclusion: "unique",
};

const GROUP_ICONS: Record<GroupKind, string> = {
  table: "table",
  view: "view",
  function: "function",
  procedure: "procedure",
  sequence: "sequence",
};

function iconName(item: RowItem): string {
  if (item.type === "connection") {
    return "database";
  }
  const node = item.node;
  switch (node.kind) {
    case "sqlFolder":
      return "folder";
    case "sqlFile":
      return "file";
    case "database":
      return "database";
    case "schema":
      return "schema";
    case "group":
      return GROUP_ICONS[node.group];
    case "relation":
      if (node.relationKind === "table") {
        return "table";
      }
      return node.materialized ? "materializedView" : "view";
    case "routine":
      return node.routineKind;
    case "sequence":
      return "sequence";
    case "trigger":
      return "trigger";
    case "folder":
      return "folder";
    case "column":
      // A column in both keys shows the key; its detail names the foreign key.
      return node.primaryKey ? "key" : node.foreignKey ? "link" : "column";
    case "index":
      return node.primaryKey ? "key" : "index";
    case "constraint":
      return CONSTRAINT_ICONS[node.constraintKind];
    case "message":
      return "info";
  }
}

/** A small stroke icon for a tree row. */
export function RowIcon({ item }: { item: RowItem }) {
  const name = iconName(item);
  const fill = FILLS[name];
  return (
    <svg className={styles.icon} data-icon={name} viewBox="0 0 16 16" aria-hidden="true">
      {fill && <path className={styles.iconFill} d={fill} />}
      <path d={PATHS[name]} />
    </svg>
  );
}
