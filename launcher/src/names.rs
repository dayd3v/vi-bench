//! The words and names the pages show for what the engine reports, and the checks on what the user types.

use serde_json::Value;

use crate::look::Tone;

pub fn set_title(set: &str) -> &str {
    match set {
        "quick" => "Quick check",
        "medium" | "short" => "Medium run",
        "long" => "Benchmark",
        "synthetic" => "Synthetic run",
        "report" => "PortWatch report",
        "" => "Earlier run",
        other => other,
    }
}

pub fn scene_title(phase: &str) -> String {
    let (scene, ph) = phase.split_once('.').unwrap_or((phase, ""));
    let t = match scene {
        "highway_interchange" => "Highway interchange",
        "street_crowd" => "Busy street",
        "street_night_storm" => "Busy street, night storm",
        "city_drive" => "City drive",
        "city_walk" => "City walk",
        "fast_drive" => "Fast drive",
        "water" => "On the water",
        "indoor_day" => "Indoors, day",
        "indoor_night" => "Indoors, night",
        "synthetic_action" => "Synthetic action",
        "synthetic_drive" => "Synthetic drive",
        "synthetic_crowd" => "Synthetic crowd",
        "synthetic_lights" => "Synthetic lights",
        other => other,
    };
    match ph {
        "" | "populated" | "drive" | "walk" | "action" => t.to_string(),
        "empty_slow" => format!("{t}, empty, slow motion"),
        "empty" => format!("{t}, empty"),
        "populated_slow" => format!("{t}, slow motion"),
        other => format!("{t}, {}", other.replace('_', " ")),
    }
}

/// The phases PortWatch numbers come from (same rule as the engine's real_gameplay): the game's own crowd
/// and traffic, driving or walking; never empty or slow motion.
pub fn real_gameplay(phase: &str) -> bool {
    matches!(phase.split_once('.'), Some((_, "populated" | "drive" | "walk")))
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn day(day: &str, month: &str) -> String {
    let (d, m): (u32, usize) = (day.parse().unwrap_or(1), month.parse().unwrap_or(1));
    format!("{d} {}", MONTHS[(m.max(1) - 1).min(11)])
}

/// Year, day and time of a session's name, 20261213-223448.
fn stamp(s: &str) -> Option<(&str, String, String)> {
    let b = s.as_bytes();
    if b.len() < 13 || !s.is_ascii() || b[8] != b'-' {
        return None;
    }
    Some((&s[..4], day(&s[6..8], &s[4..6]), format!("{}:{}", &s[9..11], &s[11..13])))
}

/// 20261213-223448 -> 13 Dec 22:34
pub fn nice_date(s: &str) -> String {
    stamp(s).map_or_else(|| s.to_string(), |(_, d, t)| format!("{d} {t}"))
}

/// 20261213-223448 -> 13 Dec 2026, 22:34
pub fn long_date(s: &str) -> String {
    stamp(s).map_or_else(|| s.to_string(), |(y, d, t)| format!("{d} {y}, {t}"))
}

/// The engine's exact build ("0.7.0 · ad61e45 · built 2026-12-13 16:15") with short readable dates
/// ("… · built 13 Dec 16:15"; the full build id is in the tooltip where it is shown).
pub fn nice_exact(s: &str) -> String {
    s.split(" · ")
        .map(|part| {
            for pre in ["built ", "from "] {
                if let Some(d) = part.strip_prefix(pre)
                    && d.len() >= 16
                    && d.is_ascii()
                    && d.as_bytes()[4] == b'-'
                {
                    return format!("{pre}{} {}", day(&d[8..10], &d[5..7]), &d[11..16]);
                }
            }
            part.to_string()
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// First letter upper case (the engine's notes start lower case).
pub fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Minutes as people say them.
pub fn duration(minutes: f32) -> String {
    let m = minutes.round().max(1.0) as u32;
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub fn words(v: &Value) -> Vec<&str> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default()
}

/// What a comparison says about one scene.
pub fn verdict(c: &Value) -> String {
    let v = c["verdict"].as_str().unwrap_or("");
    match (v, c["diff_pct"].as_f64()) {
        ("better", Some(p)) => format!("{:.1} % faster", p.abs()),
        ("worse", Some(p)) => format!("{:.1} % slower", p.abs()),
        ("no_clear_difference", Some(p)) => format!("No clear difference ({p:+.1} %)"),
        ("insufficient_runs", _) => "Needs 2 or more runs each".into(),
        _ => sentence(&v.replace('_', " ")),
    }
}

/// What a finished session's result says at the top of the page. The player's saves come before everything else:
/// an earlier finished run must not make that warning look like an ordinary failure.
pub fn result_text(r: &Value, stopped: bool) -> (String, Tone) {
    if let Some(why) = r["halted"].as_str() {
        return (format!("Ended early: {}.", why.trim_end_matches('.')), Tone::Bad);
    }
    let why = r["reason"].as_str();
    match r["exit_code"].as_i64().unwrap_or(-1) {
        3 if stopped => ("Stopped. The finished runs are in the result.".to_string(), Tone::Warn),
        4 if stopped => ("Stopped before a run was finished.".to_string(), Tone::Quiet),
        0 => ("All runs done.".to_string(), Tone::Good),
        3 => (
            match why {
                Some(w) => format!("Some runs failed; the others are in the result. {}", sentence(w)),
                None => "Some runs failed; the others are in the result.".to_string(),
            },
            Tone::Warn,
        ),
        9 => ("Another benchmark is already running.".to_string(), Tone::Bad),
        _ => (format!("The run failed: {}", sentence(why.or(r["status"].as_str()).unwrap_or("?"))), Tone::Bad),
    }
}

/// A build folder's name as a variant's: the engine takes up to 40 characters, and no two may be the same.
pub fn variant_name(folder: &str, taken: &[String]) -> String {
    let cut = |n: usize| folder.chars().take(n).collect::<String>().trim_matches([' ', '.']).to_string();
    let first = match cut(40) {
        n if n.is_empty() => "build".to_string(),
        n => n,
    };
    let free = |n: &String| !taken.iter().any(|t| t.to_lowercase() == n.to_lowercase());
    std::iter::once(first.clone()).chain((2..).map(|i| format!("{}-{i}", if first == "build" { first.clone() } else { cut(36) }))).find(free).unwrap_or(first)
}

/// The settings to compare with: NAME=VALUE, several separated by commas. Anything else is an error in words, never
/// left out: the build would be compared with itself, and the result would say the setting does nothing.
pub fn parse_env(s: &str) -> Result<serde_json::Map<String, Value>, String> {
    let mut m = serde_json::Map::new();
    for pair in s.split([',', ';', '\n']).map(str::trim).filter(|p| !p.is_empty()) {
        let name_ok = |k: &str| k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && k.starts_with(|c: char| !c.is_ascii_digit());
        match pair.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
            Some((k, v)) if name_ok(k) => {
                if m.insert(k.to_string(), Value::String(v.to_string())).is_some() {
                    return Err(format!("{k} is there twice."));
                }
            }
            _ => return Err(format!("\"{pair}\" isn't NAME=VALUE. A value can't contain a comma or semicolon here.")),
        }
    }
    if m.is_empty() { Err("Type the setting to test, as NAME=VALUE.".into()) } else { Ok(m) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn changed_saves_are_never_just_a_failed_run() {
        let why = "your own saves changed during the run";
        for code in [3, 4] {
            let (text, tone) = result_text(&json!({"exit_code": code, "halted": why, "reason": why}), false);
            assert!(text.contains(why) && tone == Tone::Bad, "{text}");
        }
        assert!(result_text(&json!({"exit_code": 3, "reason": "exit code 5"}), false).0.contains("xit code 5"));
        assert_eq!(result_text(&json!({"exit_code": 0, "halted": null, "reason": null}), false).1, Tone::Good);
    }

    #[test]
    fn variant_names_fit_and_differ() {
        let taken = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(variant_name("one", &taken(&["two"])), "one");
        assert_eq!(variant_name("Bin", &taken(&["bin"])), "Bin-2");
        assert_eq!(variant_name("bin", &taken(&["Bin", "Bin-2"])), "bin-3");
        assert_eq!(variant_name("..", &taken(&["build"])), "build-2");
        let long = "x".repeat(70);
        let a = variant_name(&long, &[]);
        let b = variant_name(&long, std::slice::from_ref(&a));
        assert!(a.len() == 40 && b.len() <= 40 && a != b);
    }

    #[test]
    fn a_setting_is_taken_whole_or_refused() {
        assert_eq!(Value::Object(parse_env(" A_B=1, C = x=y ;").unwrap()), json!({"A_B": "1", "C": "x=y"}));
        for (text, word) in [("", "Type"), (" , ", "Type"), ("LARP_RT", "LARP_RT"), ("A=1,2", "\"2\""), ("A=1;b c=2", "b c"), ("=1", "=1"), ("1A=1", "1A"), ("A=1,A=2", "twice")] {
            assert!(parse_env(text).unwrap_err().contains(word), "{text}");
        }
    }

    #[test]
    fn dates_and_times_read_well() {
        assert_eq!(nice_date("20261213-223448"), "13 Dec 22:34");
        assert_eq!(long_date("20261213-223448"), "13 Dec 2026, 22:34");
        assert_eq!(nice_date("something"), "something");
        assert_eq!(nice_exact("0.7.0 · ad61e45 · built 2026-12-13 16:15"), "0.7.0 · ad61e45 · built 13 Dec 16:15");
        assert_eq!([duration(2.0), duration(60.0), duration(63.4)], ["2 min", "1 h", "1 h 3 min"]);
    }
}
