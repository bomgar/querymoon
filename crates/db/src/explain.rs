//! Single-statement plans captured on a disposable connection.
use crate::driver::{Cell, CellValues, ExecError, Outcome, Session};
use crate::split::{Dialect, Unplannable, plannable};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Estimate,
    Analyze,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ExecutionPlan {
    pub raw: String,
    pub warning: Option<String>,
    pub planning_ms: Option<String>,
    pub execution_ms: Option<String>,
    /// Preorder. Parents precede children, including in multi-root plans.
    pub nodes: Vec<PlanNode>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct PlanNode {
    pub parent: Option<usize>,
    pub operation: String,
    pub details: String,
    /// Preserve engine precision and distinguish absent metrics from zero.
    pub cost: Option<String>,
    pub estimated: Option<String>,
    pub actual: Option<String>,
    pub time_ms: Option<String>,
    pub loops: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Pg,
    Json,
    Tree,
    Sqlite,
}

fn mysql_analyze(version: &str) -> Result<(&'static str, Format), ExecError> {
    if version.starts_with("MariaDB ") {
        return Ok(("ANALYZE FORMAT=JSON ", Format::Json));
    }
    if let Some(v) = version.strip_prefix("MySQL ") {
        let mut parts = v.split(['.', '-']).take(3).map(str::parse::<u32>);
        if let (Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) = (parts.next(), parts.next(), parts.next())
            && (a, b, c) >= (8, 0, 18)
        {
            // From 8.0.32 explain_format=JSON would otherwise reject Analyze.
            let prefix = if (a, b, c) >= (8, 0, 32) {
                "EXPLAIN ANALYZE FORMAT=TREE "
            } else {
                "EXPLAIN ANALYZE "
            };
            return Ok((prefix, Format::Tree));
        }
    }
    Err(ExecError::new(
        "Analyze requires MySQL 8.0.18 or newer, or MariaDB",
    ))
}

/// Whether to offer Analyze in the code action menu.
pub async fn supports_analyze(session: &Session) -> bool {
    match session.dialect() {
        Dialect::Postgres => true,
        Dialect::Sqlite => false,
        Dialect::Mysql => session
            .server_version()
            .await
            .is_ok_and(|v| mysql_analyze(&v).is_ok()),
    }
}

/// Validate before opening a connection or probing the server.
/// # Errors
/// Unsupported mode or ambiguous statement.
pub fn validate(sql: &str, dialect: Dialect, mode: Mode) -> Result<(), ExecError> {
    let analyze = mode == Mode::Analyze;
    if analyze && dialect == Dialect::Sqlite {
        return Err(ExecError::new(
            "SQLite provides estimated plans only. Use Explain instead.",
        ));
    }
    let command = if analyze { "Analyze" } else { "Explain" };
    match plannable(sql, dialect, analyze) {
        Ok(()) => Ok(()),
        Err(Unplannable::Text(what)) => Err(ExecError::new(format!(
            "{command} does not accept a statement containing {what}"
        ))),
        Err(Unplannable::Statement) => Err(ExecError::new(if analyze {
            "Analyze executes SQL and requires one unambiguous read-only SELECT"
        } else {
            "Explain requires one unambiguous query or DML statement"
        })),
    }
}

/// Consumes a fresh session so a read-only transaction cannot affect user work.
/// # Errors
/// Unsupported request, connection failure or server error.
pub async fn capture(session: Session, sql: &str, mode: Mode) -> Result<ExecutionPlan, ExecError> {
    let result = run(&session, sql, mode).await;
    session.close().await;
    result
}

async fn run(session: &Session, sql: &str, mode: Mode) -> Result<ExecutionPlan, ExecError> {
    let dialect = session.dialect();
    validate(sql, dialect, mode)?;
    let (prefix, format) = match (dialect, mode) {
        (Dialect::Postgres, Mode::Estimate) => ("EXPLAIN (FORMAT JSON) ", Format::Pg),
        (Dialect::Postgres, Mode::Analyze) => {
            ("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) ", Format::Pg)
        }
        (Dialect::Mysql, Mode::Estimate) => ("EXPLAIN FORMAT=JSON ", Format::Json),
        (Dialect::Mysql, Mode::Analyze) => mysql_analyze(&session.server_version().await?)?,
        (Dialect::Sqlite, _) => ("EXPLAIN QUERY PLAN ", Format::Sqlite),
    };
    // MySQL refuses even EXPLAIN FORMAT=JSON UPDATE in a read-only
    // transaction. Estimate always uses a fixed, non-executing prefix.
    if dialect == Dialect::Postgres || mode == Mode::Analyze {
        session.execute("START TRANSACTION READ ONLY", 1).await?;
    }
    let outcome = session
        .execute_with(&format!("{prefix}{sql}"), 512, CellValues::Full)
        .await
        .map_err(|mut err| {
            err.position = err.position.and_then(|p| p.checked_sub(prefix.len()));
            err
        })?;
    let Outcome::Rows { mut page, .. } = outcome else {
        return Err(ExecError::new("Server returned no execution plan"));
    };
    let mut rows = Vec::new();
    loop {
        rows.extend(page.rows);
        if !page.more {
            break;
        }
        page = session.fetch(512).await?;
    }
    Ok(decode(&rows, format))
}

fn decode(rows: &[Vec<Cell>], format: Format) -> ExecutionPlan {
    let raw = if format == Format::Sqlite {
        serde_json::to_string_pretty(rows).unwrap_or_default()
    } else {
        rows.iter()
            .filter_map(|row| row.first()?.as_deref())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut plan = ExecutionPlan {
        raw,
        ..Default::default()
    };
    let parsed = match format {
        Format::Sqlite => sqlite(rows, &mut plan.nodes),
        Format::Tree => tree(&plan.raw, &mut plan.nodes),
        Format::Pg | Format::Json => {
            serde_json::from_str::<Value>(&plan.raw)
                .ok()
                .and_then(|value| {
                    if format == Format::Pg {
                        let top = value.get(0)?;
                        plan.planning_ms = metric(&top["Planning Time"]);
                        plan.execution_ms = metric(&top["Execution Time"]);
                        postgres(top.get("Plan")?, None, &mut plan.nodes)
                    } else {
                        plan.planning_ms = metric(&value["query_optimization"]["r_total_time_ms"]);
                        plan.execution_ms = metric(&value["query_block"]["r_total_time_ms"]);
                        mysql(&value, None, &mut plan.nodes);
                        value.get("query_block").map(|_| ())
                    }
                })
        }
    };
    if parsed.is_none() || (plan.nodes.is_empty() && format != Format::Sqlite) {
        plan.nodes.clear();
        plan.warning =
            Some("Could not decode the execution plan. Showing the raw response.".into());
    }
    plan
}

fn metric(v: &Value) -> Option<String> {
    let s = match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    s.parse::<f64>().ok().filter(|n| n.is_finite()).map(|_| s)
}

fn describe(fields: &serde_json::Map<String, Value>) -> String {
    fields
        .iter()
        .map(|(key, value)| {
            let text = match value {
                Value::String(s) => s.clone(),
                _ => value.to_string(),
            };
            format!("{key}    {text}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// MariaDB reports total milliseconds across loops, unlike PostgreSQL and MySQL TREE.
fn per_loop(body: &Value) -> Option<String> {
    let total = metric(&body["r_total_time_ms"]).or_else(|| metric(&body["r_table_time_ms"]))?;
    match body["r_loops"].as_f64() {
        Some(loops) if loops > 1.0 => Some((total.parse::<f64>().ok()? / loops).to_string()),
        _ => Some(total),
    }
}

fn postgres(value: &Value, parent: Option<usize>, nodes: &mut Vec<PlanNode>) -> Option<()> {
    let mut details = value.as_object()?.clone();
    let children = details.shift_remove("Plans");
    let mut operation = value["Node Type"].as_str()?.to_owned();
    if let Some(name) = value["Relation Name"].as_str() {
        operation.push_str(" on ");
        operation.push_str(name);
    }
    let index = nodes.len();
    nodes.push(PlanNode {
        parent,
        operation,
        details: describe(&details),
        cost: metric(&value["Total Cost"]),
        estimated: metric(&value["Plan Rows"]),
        actual: metric(&value["Actual Rows"]),
        time_ms: metric(&value["Actual Total Time"]),
        loops: metric(&value["Actual Loops"]),
    });
    if let Some(children) = children {
        for child in children.as_array()? {
            postgres(child, Some(index), nodes)?;
        }
    }
    Some(())
}

fn sqlite(rows: &[Vec<Cell>], nodes: &mut Vec<PlanNode>) -> Option<()> {
    let mut ids = HashMap::new();
    for row in rows {
        let [Some(id), Some(parent), _, Some(operation)] = row.as_slice() else {
            return None;
        };
        let parent = if parent == "0" {
            None
        } else {
            Some(*ids.get(parent)?)
        };
        ids.insert(id, nodes.len());
        nodes.push(PlanNode {
            parent,
            operation: operation.clone(),
            details: format!("Node {id}"),
            ..Default::default()
        });
    }
    Some(())
}

fn mysql_operation(value: &Value) -> bool {
    value.is_object()
        || value
            .as_array()
            .is_some_and(|items| items.iter().any(Value::is_object))
}

// Both JSON dialects wrap operations in objects keyed by operation name.
// Keep nested metadata (costs, buffer statistics, key parts) on its owner.
fn mysql(value: &Value, parent: Option<usize>, nodes: &mut Vec<PlanNode>) {
    if let Some(items) = value.as_array() {
        for item in items {
            mysql(item, parent, nodes);
        }
        return;
    }
    let Some(map) = value.as_object() else { return };
    for (name, body) in map {
        if !mysql_operation(body)
            || matches!(
                name.as_str(),
                "cost_info"
                    | "query_optimization"
                    | "r_engine_stats"
                    | "used_columns"
                    | "used_key_parts"
                    | "ref"
                    | "possible_keys"
            )
        {
            continue;
        }
        let mut operation = name.replace('_', " ");
        if let Some(table) = body["table_name"].as_str() {
            operation = format!(
                "{} on {table}",
                body["access_type"].as_str().unwrap_or("table")
            );
        }
        let mut details = body.as_object().cloned().unwrap_or_default();
        details.retain(|key, v| {
            !mysql_operation(v) || matches!(key.as_str(), "cost_info" | "r_engine_stats")
        });
        let cost = &body["cost_info"];
        let index = nodes.len();
        nodes.push(PlanNode {
            parent,
            operation,
            details: describe(&details),
            cost: metric(&cost["query_cost"]).or_else(|| metric(&cost["prefix_cost"])),
            estimated: metric(&body["rows"]).or_else(|| metric(&body["rows_examined_per_scan"])),
            actual: metric(&body["r_rows"]),
            loops: metric(&body["r_loops"]),
            time_ms: per_loop(body),
        });
        if name == "nested_loop"
            && let Some(steps) = body.as_array()
        {
            mysql_join(steps, index, nodes);
        } else {
            mysql(body, Some(index), nodes);
        }
    }
}

// A table's prefix_cost includes previous tables of this join. Keep the
// server value in details, but attribute only the increment to each sibling.
fn mysql_join(steps: &[Value], parent: usize, nodes: &mut Vec<PlanNode>) {
    let mut previous = Some(0.0_f64);
    for step in steps {
        let start = nodes.len();
        mysql(step, Some(parent), nodes);
        let info = &step["table"]["cost_info"];
        let prefix = metric(&info["prefix_cost"]).and_then(|s| s.parse::<f64>().ok());
        if let Some(total) = prefix
            && let Some(table) = nodes.get_mut(start)
        {
            // MySQL reports costs to two decimals. A missing preceding
            // prefix leaves the incremental cost unknown.
            table.cost = previous
                .filter(|&base| total >= base)
                .map(|base| format!("{:.2}", total - base));
        }
        previous = prefix;
    }
}

// MySQL TREE metrics are suffixes. Predicates can themselves contain
// parentheses, spaces and comparisons.
fn tree(raw: &str, nodes: &mut Vec<PlanNode>) -> Option<()> {
    let mut stack = Vec::<(usize, usize)>::new();
    for line in raw.lines().filter(|s| !s.trim().is_empty()) {
        let depth = line.len() - line.trim_start().len();
        let body = line.trim_start().strip_prefix("->")?.trim();
        while stack.last().is_some_and(|(indent, _)| *indent >= depth) {
            stack.pop();
        }
        let mut node = PlanNode {
            parent: stack.last().map(|(_, i)| *i),
            details: body.to_owned(),
            ..Default::default()
        };
        let mut label = body;
        while let Some((before, group)) = label.strip_suffix(')').and_then(|s| s.rsplit_once(" ("))
        {
            let actual = group.starts_with("actual ");
            if group == "never executed" {
                node.loops = Some("0".into());
            } else if actual || group.starts_with("cost=") {
                for field in group.split_whitespace() {
                    let Some((key, value)) = field.split_once('=') else {
                        continue;
                    };
                    let value = value.rsplit("..").next()?.to_owned();
                    if value.parse::<f64>().is_err() {
                        continue;
                    }
                    match key {
                        "rows" if actual => node.actual = Some(value),
                        "rows" => node.estimated = Some(value),
                        "cost" => node.cost = Some(value),
                        "time" => node.time_ms = Some(value),
                        "loops" => node.loops = Some(value),
                        _ => {}
                    }
                }
            } else {
                break;
            }
            label = before.trim_end();
        }
        label.clone_into(&mut node.operation);
        stack.push((depth, nodes.len()));
        nodes.push(node);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn analyze_string_functions_without_allowing_writes_or_locks() {
        for dialect in [Dialect::Postgres, Dialect::Mysql] {
            for sql in [
                "select substring(name from 1 for 3) from users",
                "select substring(name from 1 for length(name)) from users",
            ] {
                validate(sql, dialect, Mode::Analyze).unwrap();
            }
            for sql in [
                "select * from users for /* comment */ share",
                "select * from users for key share",
                "select * from users for no key update",
                "select * from users for update",
                "with x as (insert into users values (1) returning *) select * from x",
            ] {
                assert!(validate(sql, dialect, Mode::Analyze).is_err(), "{sql}");
            }
        }
        validate(
            "select insert('abc', 1, 1, 'x')",
            Dialect::Mysql,
            Mode::Analyze,
        )
        .unwrap();
        assert!(validate("select next value for seq", Dialect::Mysql, Mode::Analyze).is_err());
    }

    #[test]
    fn safety() {
        for sql in [
            "delete from t",
            "with x as (delete from t returning *) select * from x",
            "with x as (select 1) replace into t select * from x",
            "select 1 into outfile 'a'",
            "select 1 /*! INTO OUTFILE 'a' */",
            "select 1 /*M! into @v */",
            "select 1; select 2",
            "select * from t for update",
            "select @x := 1",
            "select nextval('x')",
            "table t",
        ] {
            assert!(
                validate(sql, Dialect::Mysql, Mode::Analyze).is_err(),
                "{sql}"
            );
        }
        assert!(validate("update t set x=1", Dialect::Postgres, Mode::Estimate).is_ok());
        assert!(
            validate(
                "with a as (select 'delete') select * from a",
                Dialect::Postgres,
                Mode::Analyze
            )
            .is_ok()
        );
        // CRLF files (fileformat=dos) and PostgreSQL regexes.
        let crlf = "select *\r\nfrom t\r\nwhere a = 1";
        for dialect in [Dialect::Postgres, Dialect::Mysql] {
            assert!(validate(crlf, dialect, Mode::Estimate).is_ok());
            assert!(validate(crlf, dialect, Mode::Analyze).is_ok());
        }
        let regex = r"select * from t where a ~ '^\d+$'";
        assert!(validate(regex, Dialect::Postgres, Mode::Estimate).is_ok());
        // Analyze stays closed where quoting or line ends could differ.
        let err = validate(regex, Dialect::Postgres, Mode::Analyze).unwrap_err();
        assert!(err.message.contains("backslash"), "{}", err.message);
        let lone_cr = "select 1 -- x\rfrom t";
        assert!(validate(lone_cr, Dialect::Mysql, Mode::Analyze).is_err());
        assert!(validate(lone_cr, Dialect::Mysql, Mode::Estimate).is_ok());
        let err = validate("select 1; select 2", Dialect::Postgres, Mode::Estimate).unwrap_err();
        assert!(err.message.contains("semicolon"), "{}", err.message);
        assert!(
            validate(
                "select * from t where obj @> '{}'::jsonb",
                Dialect::Postgres,
                Mode::Analyze
            )
            .is_ok()
        );
        for dialect in [Dialect::Postgres, Dialect::Mysql] {
            assert!(
                validate(
                    "select replace(name, 'a', 'b') from t",
                    dialect,
                    Mode::Analyze
                )
                .is_ok()
            );
        }
        assert_eq!(mysql_analyze("MySQL 8.0.31").unwrap().0, "EXPLAIN ANALYZE ");
        assert_eq!(
            mysql_analyze("MySQL 8.0.32").unwrap().0,
            "EXPLAIN ANALYZE FORMAT=TREE "
        );
        assert!(mysql_analyze("MySQL 8.0.17").is_err());
        assert!(mysql_analyze("MySQL unknown").is_err());
        assert!(mysql_analyze("MySQL 8.0.18-commercial").is_ok());
    }
    #[test]
    fn mysql_partition_names_stay_in_table_details() {
        let raw = r#"{"query_block":{"nested_loop":[
            {"table":{"table_name":"a","partitions":["p0","p1"]}}
        ]}}"#;
        let plan = decode(&[vec![Some(raw.into())]], Format::Json);
        assert_eq!(plan.nodes.len(), 3);
        assert_eq!(plan.nodes[2].operation, "table on a");
        assert!(plan.nodes[2].details.contains(r#"["p0","p1"]"#));
    }

    #[test]
    fn mysql_join_costs_are_incremental() {
        let raw = r#"{"query_block":{"cost_info":{"query_cost":"101.00"},"nested_loop":[
            {"table":{"table_name":"a","cost_info":{"prefix_cost":"100.00"}}},
            {"table":{"table_name":"b","cost_info":{"prefix_cost":"101.00"}}}
        ]}}"#;
        let plan = decode(&[vec![Some(raw.into())]], Format::Json);
        assert_eq!(plan.nodes[2].cost.as_deref(), Some("100.00"));
        assert_eq!(plan.nodes[3].cost.as_deref(), Some("1.00"));
        assert!(plan.nodes[3].details.contains("101.00"));
    }

    #[test]
    fn variations() {
        let parse = |s: &str, f| decode(&[vec![Some(s.into())]], f);
        let pg = parse(
            r#"[{"Plan":{"Node Type":"Future","Plans":[{"Node Type":"Scan","Actual Rows":0,"Filter":"a"}]}}]"#,
            Format::Pg,
        );
        assert_eq!(pg.nodes[1].actual.as_deref(), Some("0"));
        assert_eq!(pg.nodes[1].parent, Some(0));
        let my = parse(
            "-> Filter: (a > 1)  (cost=1..2 rows=3) (actual time=0..1.5 rows=4 loops=2)\n  -> Lookup (never executed)",
            Format::Tree,
        );
        assert_eq!(my.nodes[0].operation, "Filter: (a > 1)");
        assert_eq!(my.nodes[0].time_ms.as_deref(), Some("1.5"));
        assert_eq!(my.nodes[1].loops.as_deref(), Some("0"));
        let raw = "!".repeat(20000);
        for f in [Format::Json, Format::Pg, Format::Tree, Format::Sqlite] {
            let bad = parse(&raw, f);
            assert!(bad.warning.is_some() && bad.raw.contains(&raw));
        }
    }
}
