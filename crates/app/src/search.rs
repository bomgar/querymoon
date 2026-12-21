//! What the connection tree's search looks through in a connected connection:
//! its schemas, tables and views, from the cached schema catalog (so objects in
//! schemas not expanded yet are found).

use querymoon_db::driver::RelationKind;
use querymoon_db::driver::catalog::Catalog;
use serde::Serialize;

/// The searchable objects of a connection, in tree order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CatalogOutline {
    /// The active database (PostgreSQL), the tree level above the schemas.
    pub database: Option<String>,
    pub schemas: Vec<SchemaOutline>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct SchemaOutline {
    pub name: String,
    /// Tables first, then views (as the tree groups them), each in catalog order.
    pub relations: Vec<RelationOutline>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct RelationOutline {
    pub name: String,
    pub kind: RelationKind,
}

/// The outline of a catalog: names only, ordered like the tree.
#[must_use]
pub fn outline(catalog: &Catalog, database: Option<String>) -> CatalogOutline {
    let schemas = catalog
        .schemas
        .iter()
        .map(|schema| {
            // The catalog lists relations in the database's order, like the tree.
            let of = |kind: RelationKind| {
                schema
                    .relations
                    .iter()
                    .filter(move |r| r.kind == kind)
                    .map(|r| RelationOutline {
                        name: r.name.clone(),
                        kind: r.kind,
                    })
            };
            SchemaOutline {
                name: schema.name.clone(),
                relations: of(RelationKind::Table)
                    .chain(of(RelationKind::View))
                    .collect(),
            }
        })
        .collect();
    CatalogOutline { database, schemas }
}

#[cfg(test)]
mod tests {
    use super::*;
    use querymoon_db::driver::catalog::{RelationInfo, SchemaCatalog};

    fn relation(name: &str, kind: RelationKind) -> RelationInfo {
        RelationInfo {
            name: name.into(),
            kind,
            comment: None,
            columns: Vec::new(),
        }
    }

    #[test]
    fn lists_tables_then_views_per_schema() {
        let catalog = Catalog {
            schemas: vec![
                SchemaCatalog {
                    name: "public".into(),
                    relations: vec![
                        relation("customers", RelationKind::Table),
                        relation("a_view", RelationKind::View),
                        relation("orders", RelationKind::Table),
                    ],
                },
                SchemaCatalog {
                    name: "empty".into(),
                    relations: Vec::new(),
                },
            ],
            ..Catalog::default()
        };
        let outline = outline(&catalog, Some("shop".into()));
        assert_eq!(outline.database.as_deref(), Some("shop"));
        let names: Vec<(&str, RelationKind)> = outline.schemas[0]
            .relations
            .iter()
            .map(|r| (r.name.as_str(), r.kind))
            .collect();
        assert_eq!(
            names,
            [
                ("customers", RelationKind::Table),
                ("orders", RelationKind::Table),
                ("a_view", RelationKind::View),
            ]
        );
        assert_eq!(outline.schemas[1].name, "empty");
        assert_eq!(outline.schemas[1].relations, []);
    }
}
