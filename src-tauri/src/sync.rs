//! Two-way sync of Claude desktop Code-session records between the subscription
//! ("1p") and gateway ("3p") session folders. Transcripts live in ~/.claude and are
//! already shared, so only the small `local_*.json` records are copied.

use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Fields tied to a claude.ai account; gateway mode must not inherit them.
const FIRST_PARTY_ONLY: &[&str] = &[
    "saidFirstParty",
    "connectorKeyHolders",
    "remoteMcpServersConfig",
    "enabledMcpTools",
    "toolSurfaceSnapshot",
    "promptAppendSnapshot",
    "cliMcpAppServerNames",
    "sessionSettings",
    "turnOpenAt",
    "alwaysAllowedReasons",
    "sessionPermissionUpdates",
    "spawnSeed",
];

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct Report {
    pub added_to_gateway: usize,
    pub added_to_subscription: usize,
    pub updated_in_gateway: usize,
    pub updated_in_subscription: usize,
    /// Gateway sessions that belong to another claude.ai account's folder.
    pub skipped_other_account: usize,
    pub errors: Vec<String>,
}

fn is_session_file(name: &str) -> bool {
    name.starts_with("local_") && name.ends_with(".json")
}

pub fn session_names(dir: &Path) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        if is_session_file(&name) {
            out.push(name);
        }
    }
    Ok(out)
}

fn read_obj(p: &Path) -> Option<Map<String, Value>> {
    match serde_json::from_slice(&fs::read(p).ok()?).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

/// When the session was last active; falls back to file mtime (ms).
fn activity(rec: &Map<String, Value>, p: &Path) -> u64 {
    rec.get("lastActivityAt").and_then(Value::as_u64).unwrap_or_else(|| {
        fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    })
}

/// Write via a temp file + rename so the app never reads a half-written record.
fn write_atomic(p: &Path, v: &Map<String, Value>) -> io::Result<()> {
    let tmp = p.with_extension("json.cms-tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    fs::rename(&tmp, p)
}

fn for_gateway(mut rec: Map<String, Value>) -> Map<String, Value> {
    for k in FIRST_PARTY_ONLY {
        rec.remove(*k);
    }
    rec.insert("cliBinaryPin".into(), Value::Null);
    rec.insert("interruptedAwaitingPerson".into(), Value::Null);
    rec
}

/// Gateway record onto the subscription copy, keeping that copy's account-only fields.
fn for_subscription(src: Map<String, Value>, existing: Option<Map<String, Value>>) -> Map<String, Value> {
    let mut out = existing.unwrap_or_default();
    for (k, v) in src {
        out.insert(k, v);
    }
    out.insert("cliBinaryPin".into(), Value::Null);
    out.insert("interruptedAwaitingPerson".into(), Value::Null);
    out
}

/// Sync `sub` (subscription folder) and `gw` (gateway folder) both ways; the more
/// recently active copy wins. `other_accounts` holds session file names that belong
/// to other claude.ai accounts, which are never copied into `sub`.
/// Deletions are not propagated, so nothing is ever removed.
pub fn sync(sub: &Path, gw: &Path, other_accounts: &HashSet<String>, dry_run: bool) -> io::Result<Report> {
    let mut r = Report::default();
    let mut names: Vec<String> = session_names(sub)?;
    names.extend(session_names(gw)?);
    names.sort();
    names.dedup();

    for name in names {
        let (ps, pg) = (sub.join(&name), gw.join(&name));
        let (rs, rg) = (read_obj(&ps), read_obj(&pg));
        let res = match (rs, rg) {
            (Some(s), None) => {
                r.added_to_gateway += 1;
                if dry_run { Ok(()) } else { write_atomic(&pg, &for_gateway(s)) }
            }
            (None, Some(g)) => {
                if other_accounts.contains(&name) {
                    r.skipped_other_account += 1;
                    continue;
                }
                r.added_to_subscription += 1;
                if dry_run { Ok(()) } else { write_atomic(&ps, &for_subscription(g, None)) }
            }
            (Some(s), Some(g)) => {
                let (ts, tg) = (activity(&s, &ps), activity(&g, &pg));
                if ts > tg {
                    r.updated_in_gateway += 1;
                    if dry_run { Ok(()) } else { write_atomic(&pg, &for_gateway(s)) }
                } else if tg > ts {
                    r.updated_in_subscription += 1;
                    if dry_run { Ok(()) } else { write_atomic(&ps, &for_subscription(g, Some(s))) }
                } else {
                    Ok(())
                }
            }
            (None, None) => Err(io::Error::other("unreadable on both sides")),
        };
        if let Err(e) = res {
            r.errors.push(format!("{name}: {e}"));
        }
    }
    Ok(r)
}

/// Session file names in every subscription account/org folder except `chosen`.
pub fn other_account_sessions(sessions_root: &Path, chosen: &Path) -> HashSet<String> {
    let chosen = fs::canonicalize(chosen).unwrap_or_else(|_| chosen.to_path_buf());
    let mut seen_dirs = HashSet::new();
    let mut out = HashSet::new();
    for org in org_dirs(sessions_root) {
        let real = fs::canonicalize(&org).unwrap_or(org);
        if real == chosen || !seen_dirs.insert(real.clone()) {
            continue;
        }
        out.extend(session_names(&real).unwrap_or_default());
    }
    out
}

/// `<root>/<account>/<org>` directories.
pub fn org_dirs(sessions_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for acct in fs::read_dir(sessions_root).into_iter().flatten().flatten() {
        if !acct.path().is_dir() {
            continue;
        }
        for org in fs::read_dir(acct.path()).into_iter().flatten().flatten() {
            if org.path().is_dir() {
                out.push(org.path());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cms-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn put(dir: &Path, name: &str, v: Value) {
        fs::write(dir.join(name), serde_json::to_vec(&v).unwrap()).unwrap();
    }
    fn get(dir: &Path, name: &str) -> Value {
        serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap()
    }

    #[test]
    fn two_way_sync() {
        let (sub, gw) = (tmp("sub"), tmp("gw"));
        // only in subscription
        put(&sub, "local_a.json", json!({"sessionId":"local_a","lastActivityAt":1,"saidFirstParty":true,"cliBinaryPin":{"v":1}}));
        // only in gateway
        put(&gw, "local_b.json", json!({"sessionId":"local_b","lastActivityAt":1}));
        // both, gateway newer: subscription keeps its account-only field
        put(&sub, "local_c.json", json!({"title":"old","lastActivityAt":1,"saidFirstParty":true}));
        put(&gw, "local_c.json", json!({"title":"new","lastActivityAt":2}));
        // both, subscription newer
        put(&sub, "local_d.json", json!({"title":"new","lastActivityAt":5,"connectorKeyHolders":[1]}));
        put(&gw, "local_d.json", json!({"title":"old","lastActivityAt":4}));
        // gateway-only but owned by another account
        put(&gw, "local_e.json", json!({"lastActivityAt":1}));
        // identical timestamps: untouched
        put(&sub, "local_f.json", json!({"title":"s","lastActivityAt":7}));
        put(&gw, "local_f.json", json!({"title":"g","lastActivityAt":7}));

        let other: HashSet<String> = ["local_e.json".to_string()].into();

        let dry = sync(&sub, &gw, &other, true).unwrap();
        assert!(!gw.join("local_a.json").exists(), "dry run must not write");

        let r = sync(&sub, &gw, &other, false).unwrap();
        assert_eq!(dry, r);
        assert_eq!(r, Report { added_to_gateway: 1, added_to_subscription: 1, updated_in_gateway: 1,
            updated_in_subscription: 1, skipped_other_account: 1, errors: vec![] });

        let a = get(&gw, "local_a.json");
        assert_eq!(a["saidFirstParty"], Value::Null);
        assert_eq!(a["cliBinaryPin"], Value::Null);
        assert!(sub.join("local_b.json").exists());
        let c = get(&sub, "local_c.json");
        assert_eq!((c["title"].as_str(), c["saidFirstParty"].as_bool()), (Some("new"), Some(true)));
        let d = get(&gw, "local_d.json");
        assert_eq!((d["title"].as_str(), d.get("connectorKeyHolders")), (Some("new"), None));
        assert!(!sub.join("local_e.json").exists());
        assert_eq!(get(&gw, "local_f.json")["title"], "g");

        // second run changes nothing (the other-account session is still skipped)
        assert_eq!(sync(&sub, &gw, &other, false).unwrap(), Report { skipped_other_account: 1, ..Default::default() });
    }
}
