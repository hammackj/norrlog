//! Triggers from EQLogParser, as alerts.
//!
//! EQLogParser exports triggers as a `.tgf.gz`: gzipped JSON, a list of
//! nodes, each a folder (`Nodes`), a trigger (`TriggerData`) or an overlay
//! (`OverlayData`). A trigger maps onto an [`AlertRule`] as a GINA one does,
//! and through the same converter, since EQLogParser writes GINA's tokens
//! (`{C}`, `{S}`, `{S1}`, `{N}`, `{TS}`) and the same .NET patterns:
//!
//! - `Pattern`, plain or `UseRegex`, is the rule's trigger;
//! - `TextToDisplay` is the banner, which is the rule's name, and
//!   `TextToSpeak` what is said;
//! - a Countdown, Fast Countdown, Progress or Looping timer keeps its length;
//! - `LockoutTime` is the rule's cooldown; without one it fires on every
//!   match, as EQLogParser does.
//!
//! What has no counterpart is said in the notes rather than dropped quietly:
//! a two-line trigger's earlier line, a timer's end-early lines, warning and
//! end announcements, trigger variables, a sound file, a loop count.
//! Overlays are layout for EQLogParser's own windows and are skipped.
//!
//! Every rule gets an id from its folder path and name, so importing the same
//! export again replaces its rules instead of adding a second copy.
//! Triggers that share both are told apart by their order; see
//! [`crate::gina::distinct_ids`].

use crate::gina::{Imported, convert, fnv};
use norrlog_api::{AlertRule, Sound};
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Node {
    name: Option<String>,
    trigger_data: Option<TriggerData>,
    overlay_data: Option<serde_json::Value>,
    nodes: Vec<Node>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct TriggerData {
    pattern: Option<String>,
    use_regex: bool,
    previous_pattern: Option<String>,
    text_to_display: Option<String>,
    text_to_speak: Option<String>,
    sound_to_play: Option<String>,
    enable_timer: bool,
    timer_type: i64,
    duration_seconds: f64,
    times_to_loop: i64,
    lockout_time: f64,
    warning_seconds: i64,
    warning_text_to_display: Option<String>,
    warning_text_to_speak: Option<String>,
    end_early_pattern: Option<String>,
    end_early_pattern2: Option<String>,
    end_early_pattern3: Option<String>,
    end_text_to_display: Option<String>,
    end_text_to_speak: Option<String>,
    match_variable_condition: Option<String>,
    variable_actions: Vec<serde_json::Value>,
}

fn some(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// An EQLogParser export, if `bytes` is one: gzipped, or the JSON inside.
/// `None` for anything else, so the caller can try GINA's formats.
pub fn read_bytes(bytes: &[u8]) -> Option<Result<Imported, String>> {
    read_bytes_within(bytes, crate::gina::MAX_EXPANDED)
}

/// [`read_bytes`], with the gzip inflated to at most `cap` bytes.
fn read_bytes_within(bytes: &[u8], cap: u64) -> Option<Result<Imported, String>> {
    let json = if bytes.starts_with(&[0x1f, 0x8b]) {
        let raw = match crate::gina::read_capped(
            flate2::read::GzDecoder::new(bytes),
            cap,
            "the export, unpacked,",
        ) {
            Ok(raw) => raw,
            Err(e) => return Some(Err(format!("not a readable .tgf.gz ({e})"))),
        };
        match String::from_utf8(raw) {
            Ok(s) => s,
            Err(e) => return Some(Err(format!("not a readable .tgf.gz ({e})"))),
        }
    } else {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim_start_matches('\u{feff}').trim_start();
        if !text.starts_with('[') {
            return None;
        }
        text.to_string()
    };
    Some(from_json(&json))
}

pub fn from_json(json: &str) -> Result<Imported, String> {
    let nodes: Vec<Node> = serde_json::from_str(json.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("not an EQLogParser trigger export ({e})"))?;
    let mut out = Imported::default();
    let mut overlays = 0;
    let mut path = Vec::new();
    walk(&nodes, &mut path, &mut out, &mut overlays);
    if overlays > 0 {
        out.notes.push(format!(
            "{overlays} overlay{} skipped: they lay out EQLogParser's own windows",
            if overlays == 1 { "" } else { "s" }
        ));
    }
    if out.rules.is_empty() && out.groups == 0 {
        return Err("no EQLogParser triggers in this file".into());
    }
    crate::gina::distinct_ids(&mut out);
    Ok(out)
}

fn walk(nodes: &[Node], path: &mut Vec<String>, out: &mut Imported, overlays: &mut usize) {
    for n in nodes {
        let name = n.name.clone().unwrap_or_default();
        if let Some(t) = &n.trigger_data {
            path.push(name.clone());
            if let Some(rule) = trigger(&name, t, path, &mut out.notes) {
                out.rules.push(rule);
            }
            path.pop();
        } else if n.overlay_data.is_some() {
            *overlays += 1;
        } else {
            out.groups += 1;
            path.push(name);
            walk(&n.nodes, path, out, overlays);
            path.pop();
        }
    }
}

fn trigger(
    title: &str,
    t: &TriggerData,
    path: &[String],
    notes: &mut Vec<String>,
) -> Option<AlertRule> {
    let text = some(&t.pattern).unwrap_or("");
    let label = if title.is_empty() { text } else { title }.to_string();
    // Notes name the folder too: an export often holds a "Warning" in each.
    let place = match path.len() {
        n if n >= 2 => format!("{} › {label}", path[n - 2]),
        _ => label.clone(),
    };
    let mut note = |why: &str| notes.push(format!("{place}: {why}"));
    if text.is_empty() {
        note("no pattern, skipped");
        return None;
    }
    let (trigger, warnings) = convert(text, t.use_regex);
    for w in warnings {
        note(&w);
    }
    if let Some(prev) = some(&t.previous_pattern) {
        note(&format!(
            "needs the line before it to match \"{prev}\"; imported to fire on its own line alone"
        ));
    }
    let name = some(&t.text_to_display).unwrap_or(&label).to_string();
    let say = some(&t.text_to_speak).map(str::to_string);
    // A sound file is a path or name ending in an audio extension; anything
    // else in that field is not a sound.
    let media = some(&t.sound_to_play).filter(|s| {
        let s = s.to_lowercase();
        [".wav", ".mp3", ".ogg", ".m4a"]
            .iter()
            .any(|e| s.ends_with(e))
    });
    if let Some(file) = media {
        note(&format!(
            "plays its own sound file ({file}); a chime plays instead"
        ));
    }
    // An old export says EnableTimer with a TimerType of 0 for a countdown.
    let kind = if t.timer_type == 0 && t.enable_timer {
        1
    } else {
        t.timer_type
    };
    let timer = if (1..=4).contains(&kind) {
        if t.duration_seconds <= 0. {
            note("its timer takes its length from the line; imported without it");
        }
        if kind == 4 && t.times_to_loop > 1 {
            note(&format!(
                "its timer loops {} times; here it counts down once",
                t.times_to_loop
            ));
        }
        if t.warning_seconds > 0
            && (some(&t.warning_text_to_display).is_some()
                || some(&t.warning_text_to_speak).is_some())
        {
            note("its timer's early warning is not carried over");
        }
        if some(&t.end_text_to_display).is_some() || some(&t.end_text_to_speak).is_some() {
            note("what it announces when its timer ends is not carried over");
        }
        if [
            &t.end_early_pattern,
            &t.end_early_pattern2,
            &t.end_early_pattern3,
        ]
        .iter()
        .any(|p| some(p).is_some())
        {
            note("the lines that end its timer early are not carried over");
        }
        t.duration_seconds.max(0.).ceil().min(24. * 3600.) as u32
    } else {
        0
    };
    if some(&t.match_variable_condition).is_some() || !t.variable_actions.is_empty() {
        note("uses trigger variables, which have no counterpart; imported without them");
    }
    Some(AlertRule {
        id: format!("eqlp-{:016x}", fnv(&path.join("\u{1f}"))),
        name,
        enabled: true,
        trigger,
        // A trigger that only speaks or only shows text makes no other sound.
        sound: if media.is_some() {
            Sound::Chime
        } else {
            Sound::None
        },
        speak: say.is_some(),
        say,
        cooldown: t.lockout_time.max(0.).ceil() as i64,
        timer,
        group: folders(path),
        error: None,
    })
}

/// The folders a trigger sits in, outermost first, from its path (which
/// ends with the trigger's own name). EQLogParser keeps every trigger under
/// one root folder, "Triggers", which says nothing and is left out.
fn folders(path: &[String]) -> Vec<String> {
    let mut f = &path[..path.len().saturating_sub(1)];
    if f.first().is_some_and(|r| r == "Triggers") {
        f = &f[1..];
    }
    f.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use norrlog_api::Trigger;
    use std::io::Write;

    /// A gzip that inflates past the budget is refused, holding no more
    /// than the budget: the shape of a decompression bomb.
    #[test]
    fn an_export_that_inflates_too_far_is_not_read() {
        let json = format!("[{}]", " ".repeat(100_000));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        gz.write_all(json.as_bytes()).unwrap();
        let bytes = gz.finish().unwrap();
        assert!(bytes.len() < 1000);
        let e = read_bytes_within(&bytes, 10_000).unwrap().unwrap_err();
        assert!(e.contains("over"), "{e}");
        // Within the budget it is read (and is simply an empty export).
        assert!(read_bytes_within(&bytes, json.len() as u64).is_some());
    }

    /// The shape EQLogParser writes: folders of triggers, an overlay beside.
    const EXPORT: &str = r#"[
      {"Id":"a","Name":"Raid","Nodes":[
        {"Id":"b","Name":"Gaze","TriggerData":{
          "Pattern":"{S} turns {C} to stone","UseRegex":false,
          "TextToDisplay":"{S} stoned you","TextToSpeak":"stoned",
          "TimerType":1,"DurationSeconds":29.5,"LockoutTime":2,
          "WarningSeconds":5,"WarningTextToSpeak":"soon"},"Nodes":[]},
        {"Id":"c","Name":"Hello","TriggerData":{"Pattern":"tells you, 'hail'",
          "SoundToPlay":"bell.wav","PreviousPattern":"x"},"Nodes":[]}
      ]},
      {"Id":"d","Name":"Timers","OverlayData":{"IsTimerOverlay":true},"Nodes":[]},
      {"Id":"e","Name":"Old","TriggerData":{"Pattern":"^You feel (?<what>.+)$",
        "UseRegex":true,"EnableTimer":true,"TimerType":0,"DurationSeconds":12,
        "VariableActions":[{"Name":"x"}]},"Nodes":[]}
    ]"#;

    /// Two triggers with one name in one folder, and two with none, are
    /// four alerts whose ids hold from one import to the next.
    #[test]
    fn same_named_siblings_stay_apart_across_imports() {
        let json = r#"[{"Name":"Raid","Nodes":[
          {"Name":"Gate","TriggerData":{"Pattern":"begins to cast Gate"}},
          {"Name":"Gate","TriggerData":{"Pattern":"gates away"}},
          {"TriggerData":{"Pattern":"first unnamed"}},
          {"TriggerData":{"Pattern":"second unnamed"}}
        ]}]"#;
        let a = from_json(json).unwrap();
        let b = from_json(json).unwrap();
        let ids: Vec<_> = a.rules.iter().map(|r| r.id.clone()).collect();
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), 4, "{ids:?}");
        assert_eq!(
            ids,
            b.rules.iter().map(|r| r.id.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn triggers_come_over_as_alerts() {
        let got = from_json(EXPORT).unwrap();
        assert_eq!(got.groups, 1);
        assert_eq!(got.rules.len(), 3);

        let gaze = &got.rules[0];
        assert_eq!(gaze.name, "{S} stoned you");
        assert_eq!(gaze.say.as_deref(), Some("stoned"));
        assert!(gaze.speak);
        assert_eq!(gaze.timer, 30);
        assert_eq!(gaze.cooldown, 2);
        assert_eq!(gaze.sound, Sound::None);
        assert_eq!(gaze.group, vec!["Raid".to_string()]);
        assert!(got.rules[2].group.is_empty());
        match &gaze.trigger {
            Trigger::Pattern { pattern } => assert_eq!(pattern, r"(?<S>.+?) turns {C} to stone"),
            t => panic!("{t:?}"),
        }

        let hello = &got.rules[1];
        assert_eq!(hello.name, "Hello");
        assert_eq!(hello.sound, Sound::Chime);
        assert!(!hello.speak);
        assert!(
            matches!(&hello.trigger, Trigger::Contains { text } if text == "tells you, 'hail'")
        );

        // EnableTimer with TimerType 0 is an old export's countdown.
        assert_eq!(got.rules[2].timer, 12);

        let notes = got.notes.join("\n");
        for want in [
            "Raid › Gaze: its timer's early warning",
            "Raid › Hello: plays its own sound file (bell.wav)",
            "Raid › Hello: needs the line before it",
            "Old: uses trigger variables",
            "1 overlay skipped",
        ] {
            assert!(notes.contains(want), "{want} not in\n{notes}");
        }
    }

    /// The same export twice gives the same ids, so a re-import replaces.
    #[test]
    fn ids_are_stable_and_distinct() {
        let a = from_json(EXPORT).unwrap();
        let b = from_json(EXPORT).unwrap();
        let ids: Vec<_> = a.rules.iter().map(|r| r.id.clone()).collect();
        assert_eq!(
            ids,
            b.rules.iter().map(|r| r.id.clone()).collect::<Vec<_>>()
        );
        assert!(ids.iter().all(|i| i.starts_with("eqlp-")));
        assert_eq!(
            ids.len(),
            ids.iter().collect::<std::collections::HashSet<_>>().len()
        );
    }

    #[test]
    fn reads_the_gzip_and_leaves_other_files_alone() {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(EXPORT.as_bytes()).unwrap();
        let bytes = gz.finish().unwrap();
        assert_eq!(read_bytes(&bytes).unwrap().unwrap().rules.len(), 3);
        assert!(read_bytes(b"PK\x03\x04").is_none());
        assert!(read_bytes(b"<?xml version=\"1.0\"?><SharedData/>").is_none());
        assert!(read_bytes(b"[]").unwrap().is_err());
    }
}
