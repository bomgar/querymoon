import type {
  ConnectionSummary,
  ConstraintInfo,
  ConstraintKind,
  FolderKind,
  GroupKind,
  IndexInfo,
  NodeRef,
  RoutineInfo,
  TreeNode,
  TriggerInfo,
} from "../backend";

/** What a row shows: a connection or one of its descendants. */
export type RowItem =
  { type: "connection"; connection: ConnectionSummary } | { type: "node"; node: TreeNode };

/** A visible row of the flattened tree. */
export type Row = {
  key: string;
  parentKey: string | null;
  level: number;
  item: RowItem;
  /** Where to load children from; null for leaves. */
  ref: NodeRef | null;
  expanded: boolean;
  label: string;
  detail: string | null;
};

/** State of a node's children. */
export type ChildState =
  | { status: "loading" }
  | { status: "loaded"; nodes: TreeNode[] }
  | { status: "error"; message: string };

export function connectionKey(id: string): string {
  return `c:${id}`;
}

/** Key of a child node, unique among its siblings and prefixed by its parent. */
export function childKey(parentKey: string, node: TreeNode, index: number): string {
  switch (node.kind) {
    case "sqlFolder":
      return `${parentKey}/sql`;
    case "sqlFile":
      return `${parentKey}/f:${node.name}`;
    case "database":
      return `${parentKey}/db:${node.name}`;
    case "schema":
      return `${parentKey}/s:${node.name}`;
    case "group":
      return `${parentKey}/g:${node.group}`;
    case "relation":
      return `${parentKey}/r:${node.name}`;
    case "routine":
      // PostgreSQL functions are overloaded: the arguments tell them apart.
      return `${parentKey}/fn:${node.name}(${node.arguments})`;
    case "sequence":
      return `${parentKey}/seq:${node.name}`;
    case "folder":
      return `${parentKey}/d:${node.folder}`;
    case "column":
      return `${parentKey}/col:${node.name}`;
    case "index":
      return `${parentKey}/i:${node.name}`;
    case "constraint":
      return `${parentKey}/k:${node.constraintKind}:${node.name ?? index}`;
    case "trigger":
      return `${parentKey}/t:${node.name}`;
    case "message":
      return `${parentKey}/m:${index}`;
  }
}

/** Where a node's children come from (null for leaves). */
export function refOf(node: TreeNode): NodeRef | null {
  switch (node.kind) {
    case "sqlFolder":
      return { kind: "sqlFolder", connectionId: node.connectionId };
    case "database":
      // Only the active database expands: the others are switched to first.
      return node.active
        ? { kind: "database", connectionId: node.connectionId, database: node.name }
        : null;
    case "schema":
      return { kind: "schema", connectionId: node.connectionId, schema: node.name };
    case "group":
      return {
        kind: "group",
        connectionId: node.connectionId,
        schema: node.schema,
        group: node.group,
      };
    case "relation":
      return {
        kind: "relation",
        connectionId: node.connectionId,
        schema: node.schema,
        relation: node.name,
        relationKind: node.relationKind,
        indexable: node.indexable,
      };
    case "folder":
      return {
        kind: "folder",
        connectionId: node.connectionId,
        schema: node.schema,
        relation: node.relation,
        folder: node.folder,
      };
    case "sqlFile":
    case "routine":
    case "sequence":
    case "column":
    case "index":
    case "constraint":
    case "trigger":
    case "message":
      return null;
  }
}

export function labelOf(node: TreeNode): string {
  switch (node.kind) {
    case "sqlFolder":
      return "SQL files";
    case "group":
      return GROUP_LABELS[node.group];
    case "folder":
      return FOLDER_LABELS[node.folder];
    case "message":
      return node.text;
    case "sqlFile":
    case "database":
    case "schema":
    case "relation":
    case "routine":
    case "sequence":
    case "column":
    case "index":
    case "trigger":
      return node.name;
    case "constraint":
      return node.name ?? CONSTRAINT_WORDS[node.constraintKind];
  }
}

const GROUP_LABELS: Record<GroupKind, string> = {
  table: "Tables",
  view: "Views",
  function: "Functions",
  procedure: "Procedures",
  sequence: "Sequences",
};

const FOLDER_LABELS: Record<FolderKind, string> = {
  columns: "Columns",
  indexes: "Indexes",
  constraints: "Constraints",
  triggers: "Triggers",
};

const CONSTRAINT_WORDS: Record<ConstraintKind, string> = {
  primaryKey: "primary key",
  foreignKey: "foreign key",
  unique: "unique",
  check: "check",
  exclusion: "exclude",
};

export function detailOf(node: TreeNode): string | null {
  switch (node.kind) {
    case "sqlFolder":
    case "group":
      return String(node.count);
    case "column":
      return `${node.dataType}${node.nullable ? "" : " not null"}${node.foreignKey ? " · foreign key" : ""}`;
    case "database":
      return node.active ? "active" : null;
    case "schema":
      return node.isDefault ? "default" : null;
    case "relation":
      return node.materialized ? "materialized" : null;
    case "routine":
      return routineDetail(node);
    case "sequence":
      return node.dataType;
    case "trigger":
      return triggerDetail(node);
    case "index":
      return indexDetail(node);
    case "constraint":
      return constraintDetail(node);
    default:
      return null;
  }
}

/** A routine's arguments and result, e.g. `(a integer, b text) → integer`. */
export function routineDetail(routine: RoutineInfo): string {
  const args = `(${routine.arguments})`;
  return routine.result === null || routine.result === "" ? args : `${args} → ${routine.result}`;
}

/** When a trigger fires, e.g. `before insert or update · for each statement · disabled`. */
export function triggerDetail(trigger: TriggerInfo): string {
  const parts = [[trigger.timing, trigger.events.join(" or ")].filter((p) => p !== "").join(" ")];
  if (trigger.statement) {
    parts.push("for each statement");
  }
  if (!trigger.enabled) {
    parts.push("disabled");
  }
  return parts.join(" · ");
}

/** An index's columns and markers, e.g. `lower(name), id · unique · gin · where x > 0`. */
export function indexDetail(index: IndexInfo): string {
  const parts = [index.columns.join(", ")];
  if (index.primaryKey) {
    parts.push("primary key");
  } else if (index.unique) {
    parts.push(index.constraint ? "unique constraint" : "unique");
  }
  if (index.method !== null && index.method !== "btree") {
    parts.push(index.method);
  }
  if (index.partial) {
    parts.push(index.predicate === null ? "partial" : `where ${index.predicate}`);
  }
  return parts.filter((part) => part !== "").join(" · ");
}

/**
 * A constraint's columns, target or condition, e.g. `a, b · unique`,
 * `customer_id → shop.customers(id) · on delete cascade`, `check (price > 0)`.
 * The kind is named only when the label is the constraint's name (otherwise
 * the label is the kind); a foreign key's arrow speaks for itself.
 */
export function constraintDetail(constraint: ConstraintInfo): string {
  const named = constraint.name !== null;
  const word = CONSTRAINT_WORDS[constraint.constraintKind];
  const columns = constraint.columns.join(", ");
  switch (constraint.constraintKind) {
    case "primaryKey":
    case "unique":
      return named ? `${columns} · ${word}` : columns;
    case "foreignKey": {
      const target = constraint.references;
      if (target === null) {
        return columns;
      }
      const table = target.schema === null ? target.table : `${target.schema}.${target.table}`;
      const parts = [
        `${columns} → ${table}${target.columns.length > 0 ? `(${target.columns.join(", ")})` : ""}`,
      ];
      if (target.onDelete !== null) {
        parts.push(`on delete ${target.onDelete}`);
      }
      if (target.onUpdate !== null) {
        parts.push(`on update ${target.onUpdate}`);
      }
      return parts.join(" · ");
    }
    case "check":
    case "exclusion": {
      const definition = constraint.definition ?? "";
      return named ? `${word} ${definition}` : definition;
    }
  }
}

/** Is `key` the given ancestor or one of its descendants? */
export function isWithin(key: string, ancestor: string): boolean {
  return key === ancestor || key.startsWith(`${ancestor}/`);
}

/** The visible rows: connections and the loaded children of expanded nodes. */
export function flatten(
  connections: ConnectionSummary[],
  expanded: ReadonlySet<string>,
  children: ReadonlyMap<string, ChildState>,
): Row[] {
  const rows: Row[] = [];
  const addChildren = (parentKey: string, level: number) => {
    const state = children.get(parentKey);
    if (state?.status !== "loaded") {
      return;
    }
    state.nodes.forEach((node, index) => {
      const key = childKey(parentKey, node, index);
      const ref = refOf(node);
      const isExpanded = ref !== null && expanded.has(key);
      rows.push({
        key,
        parentKey,
        level,
        item: { type: "node", node },
        ref,
        expanded: isExpanded,
        label: labelOf(node),
        detail: detailOf(node),
      });
      if (isExpanded) {
        addChildren(key, level + 1);
      }
    });
  };
  for (const connection of connections) {
    const key = connectionKey(connection.id);
    const usable = connection.configError === null;
    const isExpanded = usable && expanded.has(key);
    rows.push({
      key,
      parentKey: null,
      level: 1,
      item: { type: "connection", connection },
      ref: usable ? { kind: "connection", connectionId: connection.id } : null,
      expanded: isExpanded,
      label: connection.label,
      detail: connection.engine,
    });
    if (isExpanded) {
      addChildren(key, 2);
    }
  }
  return rows;
}
