//! Finds downloaded models worth a question: ones no request has touched for a while, and ones that were downloaded and
//! never wired to an engine. Nothing here deletes anything. The owner decides, so each candidate carries what the
//! model is for and what already covers that job.

use crate::capabilities::{EngineFacts, kind_of};
use serde::Serialize;

const DAY: u64 = 86_400;

/// A download that no engine uses is only called not chosen after this long, so a file still being wired up is left alone.
pub const GRACE_DAYS: u64 = 3;

/// One engine, as far as retention needs to know it.
pub struct EngineFact {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    /// Always-on engines are kept on purpose, whatever the clock says.
    pub pinned: bool,
    pub last_served: Option<u64>,
}

/// One downloaded file from the model lock.
pub struct FileFact {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub modified: Option<u64>,
    pub catalog: Option<String>,
    pub catalog_kind: Option<String>,
}

pub struct Input<'a> {
    pub now: u64,
    pub days: u64,
    /// When last-served tracking began; a model never served is idle only since then, or since its download if later.
    pub tracking_since: u64,
    pub files: &'a [FileFact],
    pub engines: &'a [EngineFact],
    /// Role name and its chain members, in order.
    pub roles: &'a [(String, Vec<String>)],
}

#[derive(Debug, Serialize)]
pub struct RoleUse {
    pub role: String,
    /// The other members of the role's chain, already in place.
    pub others: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    /// `unused`: an engine uses it and nothing has been served for the window. `not_chosen`: no engine uses it.
    pub why: &'static str,
    pub kind: String,
    pub engines: Vec<String>,
    pub roles: Vec<RoleUse>,
    /// Engines of the same kind that are already in place and could cover the job.
    pub same_kind_in_place: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_served: Option<u64>,
    pub idle_days: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog: Option<String>,
    /// The question to put to the owner, in words: the role and what could supersede it.
    pub summary: String,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: u32,
    pub days: u64,
    pub tracking_since: u64,
    /// How many downloaded files were looked at.
    pub examined: usize,
    pub candidates: Vec<Candidate>,
}

fn norm(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

/// The last two parts of a path (`folder/file`), which stay the same when the data folder is spelled another way.
fn tail(path: &str) -> String {
    let n = norm(path);
    let parts: Vec<&str> = n.rsplit('/').take(2).collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("/")
}

fn uses_file(engine: &EngineFact, file: &FileFact) -> bool {
    let full = norm(&file.path);
    let short = tail(&file.path);
    engine.args.iter().any(|a| {
        let a = norm(a);
        a == full || (short.contains('/') && a.ends_with(&short))
    })
}

fn size_text(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gib >= 1.0 { format!("{gib:.1} GiB") } else { format!("{} MiB", bytes / (1024 * 1024)) }
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

pub fn report(input: &Input) -> Report {
    let mut candidates = Vec::new();
    for file in input.files {
        let users: Vec<&EngineFact> = input.engines.iter().filter(|e| uses_file(e, file)).collect();
        let modified = file.modified.unwrap_or(input.tracking_since);
        if users.iter().any(|e| e.pinned) {
            continue;
        }
        let engines: Vec<String> = users.iter().map(|e| e.id.clone()).collect();
        let facts = users.first().map(|e| EngineFacts { command: &e.command, args: &e.args });
        let kind = match (&file.catalog_kind, &facts) {
            (None, None) => "unknown".to_string(),
            (c, f) => kind_of(c.as_deref(), f.as_ref()).to_string(),
        };
        let last_served = users.iter().filter_map(|e| e.last_served).max();
        let (why, basis) = if users.is_empty() {
            ("not_chosen", modified)
        } else {
            ("unused", last_served.unwrap_or(input.tracking_since.max(modified)))
        };
        let idle_days = input.now.saturating_sub(basis) / DAY;
        let needed = if users.is_empty() { GRACE_DAYS } else { input.days };
        if idle_days < needed {
            continue;
        }
        let roles: Vec<RoleUse> = input
            .roles
            .iter()
            .filter(|(_, chain)| chain.iter().any(|m| engines.contains(m)))
            .map(|(name, chain)| RoleUse { role: name.clone(), others: chain.iter().filter(|m| !engines.contains(m)).cloned().collect() })
            .collect();
        let same_kind_in_place: Vec<String> = input
            .engines
            .iter()
            .filter(|e| !engines.contains(&e.id) && !uses_file(e, file))
            .filter(|e| kind_of(None, Some(&EngineFacts { command: &e.command, args: &e.args })) == kind)
            .map(|e| e.id.clone())
            .collect();
        let summary = describe(file, why, &kind, &engines, &roles, &same_kind_in_place, last_served, idle_days);
        candidates.push(Candidate {
            name: file.name.clone(),
            path: file.path.clone(),
            size_bytes: file.size,
            why,
            kind,
            engines,
            roles,
            same_kind_in_place,
            last_served,
            idle_days,
            catalog: file.catalog.clone(),
            summary,
        });
    }
    candidates.sort_by(|a, b| b.idle_days.cmp(&a.idle_days).then(b.size_bytes.cmp(&a.size_bytes)).then(a.name.cmp(&b.name)));
    Report { schema: 1, days: input.days, tracking_since: input.tracking_since, examined: input.files.len(), candidates }
}

#[allow(clippy::too_many_arguments)]
fn describe(file: &FileFact, why: &str, kind: &str, engines: &[String], roles: &[RoleUse], same_kind: &[String], last_served: Option<u64>, idle_days: u64) -> String {
    let size = size_text(file.size);
    let mut s = String::new();
    if why == "not_chosen" {
        s.push_str(&format!("{} ({size}) was downloaded {idle_days} days ago and no engine uses it. ", file.name));
    } else if last_served.is_some() {
        s.push_str(&format!("{} ({size}) last served a request {idle_days} days ago. ", file.name));
    } else {
        s.push_str(&format!("{} ({size}) has not served a request in the {idle_days} days Cogitator has known about it. ", file.name));
    }
    if !engines.is_empty() {
        s.push_str(&format!("It backs {} ({kind}). ", list(engines)));
    } else if kind != "unknown" {
        s.push_str(&format!("It is a {kind} model. "));
    }
    for r in roles {
        if r.others.is_empty() {
            s.push_str(&format!("It is the only member of the {} role, so removing it leaves that role with no model. ", r.role));
        } else {
            s.push_str(&format!("The {} role is also served by {}, which are already in place. ", r.role, list(&r.others)));
        }
    }
    if kind == "unknown" && engines.is_empty() {
        s.push_str("Its catalog entry is gone and no engine names it, so look at what it is before deciding.");
    } else if engines.is_empty() || roles.is_empty() {
        if same_kind.is_empty() {
            s.push_str(&format!("No other {kind} model is in place, so it may be the only one you have for that job."));
        } else {
            s.push_str(&format!("Other {kind} models already in place: {}.", list(same_kind)));
        }
    }
    s.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 100 * DAY;

    fn file(name: &str, path: &str, modified_days_ago: u64) -> FileFact {
        FileFact { name: name.into(), path: path.into(), size: 3 * 1024 * 1024 * 1024, modified: Some(NOW - modified_days_ago * DAY), catalog: None, catalog_kind: None }
    }

    fn engine(id: &str, path: &str, last_served_days_ago: Option<u64>, pinned: bool) -> EngineFact {
        EngineFact {
            id: id.into(),
            command: "llama-server".into(),
            args: vec!["-m".into(), path.into()],
            pinned,
            last_served: last_served_days_ago.map(|d| NOW - d * DAY),
        }
    }

    fn run(files: &[FileFact], engines: &[EngineFact], roles: &[(String, Vec<String>)], since_days_ago: u64) -> Report {
        report(&Input { now: NOW, days: 30, tracking_since: NOW - since_days_ago * DAY, files, engines, roles })
    }

    #[test]
    fn a_model_idle_past_the_window_is_a_candidate_with_its_role_and_what_covers_it() {
        let files = [file("old.gguf", "D:/m/org__old/old.gguf", 90), file("fresh.gguf", "D:/m/org__fresh/fresh.gguf", 90)];
        let engines = [
            engine("old", "D:/m/org__old/old.gguf", Some(45), false),
            engine("fresh", "D:/m/org__fresh/fresh.gguf", Some(2), false),
        ];
        let roles = [("chat".to_string(), vec!["old".to_string(), "fresh".to_string()])];
        let r = run(&files, &engines, &roles, 60);
        assert_eq!(r.candidates.len(), 1);
        let c = &r.candidates[0];
        assert_eq!((c.name.as_str(), c.why, c.idle_days), ("old.gguf", "unused", 45));
        assert_eq!(c.roles[0].role, "chat");
        assert_eq!(c.roles[0].others, vec!["fresh".to_string()]);
        assert!(c.summary.contains("also served by fresh"), "{}", c.summary);
    }

    #[test]
    fn the_only_model_of_a_role_says_so() {
        let files = [file("solo.gguf", "D:/m/org__solo/solo.gguf", 90)];
        let engines = [engine("solo", "D:/m/org__solo/solo.gguf", Some(40), false)];
        let roles = [("judge".to_string(), vec!["solo".to_string()])];
        let r = run(&files, &engines, &roles, 60);
        assert!(r.candidates[0].summary.contains("only member of the judge role"), "{}", r.candidates[0].summary);
    }

    #[test]
    fn a_model_never_served_is_idle_only_since_tracking_began() {
        let files = [file("new.gguf", "D:/m/org__new/new.gguf", 90)];
        let engines = [engine("new", "D:/m/org__new/new.gguf", None, false)];
        assert!(run(&files, &engines, &[], 10).candidates.is_empty(), "tracking is ten days old, so no verdict yet");
        let r = run(&files, &engines, &[], 40);
        assert_eq!(r.candidates[0].idle_days, 40);
        assert!(r.candidates[0].summary.contains("has not served a request in the 40 days"), "{}", r.candidates[0].summary);
    }

    #[test]
    fn a_download_no_engine_uses_is_not_chosen_after_the_grace_period() {
        let mut lost = file("lost.gguf", "D:/m/org__lost/lost.gguf", 8);
        lost.catalog_kind = Some("text".into());
        let files = [file("spare.gguf", "D:/m/org__spare/spare.gguf", 1), lost];
        let engines = [engine("other", "D:/m/org__x/x.gguf", Some(1), false)];
        let r = run(&files, &engines, &[], 60);
        assert_eq!(r.candidates.len(), 1, "a one-day-old download is left alone");
        let c = &r.candidates[0];
        assert_eq!((c.name.as_str(), c.why, c.idle_days), ("lost.gguf", "not_chosen", 8));
        assert!(c.same_kind_in_place.contains(&"other".to_string()));
        assert!(c.summary.contains("no engine uses it"), "{}", c.summary);
        assert!(c.summary.contains("Other text models already in place: other"), "{}", c.summary);
    }

    #[test]
    fn a_download_of_unknown_kind_is_not_compared_with_anything() {
        let files = [file("mystery.gguf", "D:/m/org__mystery/mystery.gguf", 20)];
        let r = run(&files, &[], &[], 60);
        assert_eq!(r.candidates[0].kind, "unknown");
        assert!(r.candidates[0].summary.contains("look at what it is before deciding"), "{}", r.candidates[0].summary);
    }

    #[test]
    fn an_always_on_engine_keeps_its_model_whatever_the_clock_says() {
        let files = [file("res.gguf", "D:/m/org__res/res.gguf", 90)];
        let engines = [engine("res", "D:/m/org__res/res.gguf", None, true)];
        assert!(run(&files, &engines, &[], 90).candidates.is_empty());
    }

    #[test]
    fn a_path_spelled_with_backslashes_or_another_drive_still_matches() {
        let files = [file("a.gguf", "D:\\Cogitator\\data\\models\\org__a\\a.gguf", 90)];
        let engines = [engine("a", "d:/cogitator/data/models/org__a/a.gguf", Some(1), false)];
        assert!(run(&files, &engines, &[], 90).candidates.is_empty(), "matched, and served yesterday");
        let moved = [engine("a", "E:/elsewhere/org__a/a.gguf", Some(1), false)];
        assert!(run(&files, &moved, &[], 90).candidates.is_empty(), "the last two path parts match");
    }
}
