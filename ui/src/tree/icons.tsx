import {
  IconBolt,
  IconCheckbox,
  IconDatabase,
  IconEye,
  IconEyeTable,
  IconFileTypeSql,
  IconFolder,
  IconFreezeColumn,
  IconFunction,
  IconHash,
  IconInfoCircle,
  IconKey,
  IconLink,
  IconListNumbers,
  IconSchema,
  IconSortDescending,
  IconSquareNumber1,
  IconTable,
} from "@tabler/icons-react";
import type { ConstraintKind, GroupKind } from "../backend";
import styles from "./ConnectionTree.module.css";
import type { RowItem } from "./model";

const ICONS = {
  database: IconDatabase,
  folder: IconFolder,
  file: IconFileTypeSql,
  schema: IconSchema,
  table: IconTable,
  view: IconEye,
  materializedView: IconEyeTable,
  function: IconFunction,
  procedure: IconListNumbers,
  sequence: IconHash,
  trigger: IconBolt,
  column: IconFreezeColumn,
  index: IconSortDescending,
  key: IconKey,
  link: IconLink,
  unique: IconSquareNumber1,
  check: IconCheckbox,
  info: IconInfoCircle,
} as const;

type IconName = keyof typeof ICONS;

const CONSTRAINT_ICONS: Record<ConstraintKind, IconName> = {
  primaryKey: "key",
  foreignKey: "link",
  unique: "unique",
  check: "check",
  exclusion: "unique",
};

const GROUP_ICONS: Record<GroupKind, IconName> = {
  table: "table",
  view: "view",
  function: "function",
  procedure: "procedure",
  sequence: "sequence",
};

function iconName(item: RowItem): IconName {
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
  const Icon = ICONS[name];
  return <Icon className={styles.icon} data-icon={name} size={14} aria-hidden="true" />;
}
