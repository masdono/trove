//! The inventory `src/contract/support.csv` against the recorded command list (AC001.1, AC001.2).

use std::collections::{BTreeMap, BTreeSet};
use trove_core::metadata;

const SUPPORT: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../contract/support.csv"));
const BACKLOG: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/Trove_Delivery_Backlog.csv"));

/// Feature id and team of every backlog row; fields may be quoted
fn backlog_owners() -> BTreeMap<String, String> {
    let mut owners = BTreeMap::new();
    for line in BACKLOG.lines().skip(1) {
        let (mut fields, mut field, mut quoted) = (Vec::new(), String::new(), false);
        for c in line.chars() {
            match c {
                '"' => quoted = !quoted,
                ',' if !quoted => fields.push(std::mem::take(&mut field)),
                c => field.push(c),
            }
        }
        fields.push(field);
        owners.insert(fields[3].clone(), fields[8].clone());
    }
    owners
}

struct Row {
    name: String,
    fields: Vec<String>,
}

fn parse(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines();
    if lines.next() != Some("name,status,feature,owner,mode,cases") {
        return Err("support.csv: wrong header".into());
    }
    lines
        .enumerate()
        .map(|(i, line)| {
            let fields: Vec<String> = line.split(',').map(str::to_string).collect();
            if fields.len() != 6 || line.contains('"') {
                return Err(format!("support.csv line {}: expected 6 plain fields", i + 2));
            }
            Ok(Row { name: fields[0].clone(), fields })
        })
        .collect()
}

/// Names as in the file: `GET`, `CLIENT ID`
fn recorded() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for command in metadata::all() {
        names.insert(command.name.to_uppercase());
        for sub in &command.subcommands {
            names.insert(sub.name.replace('|', " ").to_uppercase());
        }
    }
    names
}

fn complete(row: &Row, owners: &BTreeMap<String, String>) -> Option<&'static str> {
    let [_, status, feature, owner, mode, cases] = &row.fields[..] else { return Some("fields") };
    let cases_ok = cases.split(';').all(|c| !c.trim().is_empty() && c != "refused");
    match status.as_str() {
        "supported" if cases_ok => {}
        "planned" if cases == "refused" => {}
        "supported" | "planned" => return Some("cases"),
        _ => return Some("status"),
    }
    if !owners.contains_key(feature) {
        Some("feature")
    } else if owners[feature] != *owner {
        Some("owner")
    } else if mode != "standalone" {
        Some("mode")
    } else {
        None
    }
}

fn check(rows: &[Row]) -> Result<(), String> {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut errors = Vec::new();
    let owners = backlog_owners();
    for row in rows {
        *count.entry(&row.name).or_default() += 1;
        if let Some(what) = complete(row, &owners) {
            errors.push(format!("{}: incomplete row ({what})", row.name));
        }
    }
    let recorded = recorded();
    for name in &recorded {
        match count.get(name.as_str()) {
            None => errors.push(format!("{name}: missing row")),
            Some(1) => {}
            Some(n) => errors.push(format!("{name}: {n} rows")),
        }
    }
    errors.extend(count.keys().filter(|n| !recorded.contains(**n)).map(|n| format!("{n}: surplus row")));
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

#[test]
fn every_command_has_one_complete_row() {
    let rows = parse(SUPPORT).unwrap();
    check(&rows).unwrap();
}

#[test]
fn a_missing_row_is_named() {
    let mut rows = parse(SUPPORT).unwrap();
    rows.retain(|r| r.name != "GETEX");
    let error = check(&rows).unwrap_err();
    assert!(error.contains("GETEX"), "{error}");
}

#[test]
fn a_duplicate_row_is_named() {
    let mut rows = parse(SUPPORT).unwrap();
    rows.extend(parse(SUPPORT).unwrap().into_iter().filter(|r| r.name == "GETEX"));
    assert_eq!(check(&rows).unwrap_err(), "GETEX: 2 rows");
}

#[test]
fn a_surplus_row_is_named() {
    let mut rows = parse(SUPPORT).unwrap();
    let mut row = parse(SUPPORT).unwrap().into_iter().find(|r| r.name == "GETEX").unwrap();
    row.name = "NOSUCH".into();
    rows.push(row);
    assert_eq!(check(&rows).unwrap_err(), "NOSUCH: surplus row");
}
