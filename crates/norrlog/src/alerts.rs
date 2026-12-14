//! Alerts: the rule list and editor, what went off, and the log feed rules
//! are built from.
//!
//! The daemon decides whether something happened and puts each fire on the
//! snapshot; this view plays every fire newer than the last one played,
//! whichever tab is open. On the first snapshot it only records where the
//! sequence stands, so connecting never replays a backlog.
//!
//! `/api/alerts` is fetched when the tab opens and after every save or
//! delete. The feed (`/api/lines?since=N`) is polled every 1.5 s while the
//! tab is on screen.

use crate::api::Api;
use crate::format::when_short;
use crate::parts::{ROW, ROW_YOU, bar_row, card_suffixed, dim, empty, fill, hint, note, split};
use crate::table::tag;
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use norrlog_api::{
    AlertFire, AlertRule, AlertsReply, LinesReply, LogLine, SignalKind, Sound, Trigger,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::time::Duration;

const FEED_POLL: Duration = Duration::from_millis(1500);
const FEED_MAX: usize = 400;
const FIRES_MAX: usize = 40;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Contains,
    Pattern,
    Signal,
    BuffExpiring,
}

const KINDS: &[(Kind, &str)] = &[
    (Kind::Contains, "the log line contains…"),
    (Kind::Pattern, "the log line matches a pattern…"),
    (Kind::Signal, "something happens…"),
    (Kind::BuffExpiring, "a buff is about to expire…"),
];

/// The editor's happenings, with the editor's labels.
const SIGNALS: &[(SignalKind, &str)] = &[
    (SignalKind::CharmBroken, "a charm broke"),
    (SignalKind::CharmResisted, "a charm failed to land"),
    (SignalKind::YouDied, "you died"),
    (SignalKind::BossKilled, "a raid target died"),
    (SignalKind::LevelUp, "you levelled"),
    (SignalKind::AaGained, "you gained AA"),
    (SignalKind::Loot, "you looted something"),
    (SignalKind::Tell, "someone sent you a tell"),
    (SignalKind::SpellResisted, "your spell was resisted"),
    (SignalKind::TaskUpdated, "a task advanced"),
    (SignalKind::Achievement, "an achievement landed"),
    (SignalKind::AbilityReady, "an ability is ready again"),
];

const SOUNDS: &[(Sound, &str)] = &[
    (Sound::Chime, "chime"),
    (Sound::Bell, "bell"),
    (Sound::Alarm, "alarm"),
    (Sound::Buzz, "buzz"),
    (Sound::Blip, "blip"),
    (Sound::Thud, "thud"),
    (Sound::None, "silent"),
];

/// The list's shorter labels (`SIGNAL_LABELS`).
fn signal_label(k: SignalKind) -> &'static str {
    match k {
        SignalKind::CharmBroken => "a charm broke",
        SignalKind::CharmResisted => "a charm failed",
        SignalKind::YouDied => "you died",
        SignalKind::BossKilled => "a raid target died",
        SignalKind::LevelUp => "you levelled",
        SignalKind::AaGained => "you gained AA",
        SignalKind::Loot => "you looted something",
        SignalKind::Tell => "someone tells you",
        SignalKind::SpellResisted => "your spell resisted",
        SignalKind::TaskUpdated => "a task advanced",
        SignalKind::Achievement => "an achievement",
        SignalKind::BuffExpiring => "buff_expiring",
        SignalKind::AbilityReady => "an ability is ready",
    }
}

fn sound_name(s: Sound) -> &'static str {
    match s {
        Sound::None => "none",
        s => SOUNDS.iter().find(|x| x.0 == s).map_or("", |x| x.1),
    }
}

/// Mute and volume, this app's own: `~/.config/norrlog/alerts.json`.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    mute: bool,
    volume: u32,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            mute: false,
            volume: 70,
        }
    }
}

impl Prefs {
    fn path() -> Option<std::path::PathBuf> {
        crate::config::config_home().map(|d| d.join("norrlog/alerts.json"))
    }

    /// The saved preferences, and why they could not be read if they
    /// could not.
    fn load() -> (Self, Option<String>) {
        let Some(p) = Self::path() else {
            return (Prefs::default(), None);
        };
        Self::load_from(&p, crate::config::path().as_deref())
    }

    /// This app's file if there is one; else, once, the Electron app's
    /// `alertMute` and `alertVolume`, saved as this app's own, so an install
    /// that was muted does not start ringing after the move.
    ///
    /// Only a missing file is "no preference yet". A file that is there but
    /// unreadable, or that cannot be read at all, may have been muted, so
    /// alerts stay silent and the Electron values are not consulted; the
    /// file is left for the user to see rather than overwritten, and why is
    /// returned to show.
    fn load_from(
        path: &std::path::Path,
        legacy: Option<&std::path::Path>,
    ) -> (Self, Option<String>) {
        let silent = Prefs {
            mute: true,
            ..Prefs::default()
        };
        let unreadable = |e: &dyn std::fmt::Display| {
            let why = format!(
                "{} is unreadable ({e}); alerts are silent until it is fixed or removed",
                path.display()
            );
            eprintln!("[norrlog] {why}");
            (silent, Some(why))
        };
        match std::fs::read(path) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(p) => (p, None),
                Err(e) => unreadable(&e),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(p) = Self::legacy(legacy) else {
                    return (Prefs::default(), None);
                };
                let failed = p.save_to(path).err().map(|e| {
                    format!(
                        "the alert volume and mute could not be saved to {} ({e})",
                        path.display()
                    )
                });
                (p, failed)
            }
            Err(e) => unreadable(&e),
        }
    }

    /// The Electron app's mute and volume, if it saved either.
    fn legacy(legacy: Option<&std::path::Path>) -> Option<Prefs> {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(legacy?).ok()?).ok()?;
        let mute = v.get("alertMute").and_then(serde_json::Value::as_bool);
        let volume = v.get("alertVolume").and_then(serde_json::Value::as_f64);
        if mute.is_none() && volume.is_none() {
            return None;
        }
        let d = Prefs::default();
        Some(Prefs {
            mute: mute.unwrap_or(d.mute),
            volume: volume.map_or(d.volume, |v| v.clamp(0., 100.).round() as u32),
        })
    }

    /// Save, and say why not if the save failed.
    fn save(&self) -> Option<String> {
        let p = Self::path()?;
        self.save_to(&p).err().map(|e| {
            format!(
                "the alert volume and mute were not saved to {} ({e})",
                p.display()
            )
        })
    }

    /// Written through [`crate::config::replace_file`]: each save stages
    /// its own file, so two windows saving at once cannot rename each
    /// other's half-written bytes into place.
    fn save_to(&self, p: &std::path::Path) -> std::io::Result<()> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let b = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        crate::config::replace_file(p, &b)
    }

    /// The playing gain: nothing when muted.
    fn gain(&self) -> f32 {
        if self.mute {
            0.
        } else {
            self.volume.min(100) as f32 / 100.
        }
    }
}

struct Inputs {
    name: Entity<InputState>,
    text: Entity<InputState>,
    pattern: Entity<InputState>,
    seconds: Entity<InputState>,
    subject: Entity<InputState>,
    cooldown: Entity<InputState>,
    timer: Entity<InputState>,
    say: Entity<InputState>,
}

pub struct AlertsView {
    api: Option<Api>,
    visible: bool,
    rules: Vec<AlertRule>,
    loaded: bool,
    status: String,
    /// The rule in the editor, by id; `None` for a new one.
    editing: Option<String>,
    /// The title suffix: blank at start, `— new`, or why a rule is broken.
    editing_label: String,
    kind: Kind,
    signal: SignalKind,
    sound: Sound,
    speak: bool,
    inputs: Inputs,
    prefs: Prefs,
    /// Why the mute and volume could not be read or saved, kept apart from
    /// the status line, which every list reload rewrites.
    prefs_error: Option<String>,
    volume: Entity<SliderState>,
    /// Newest first; this session only.
    fires: Vec<AlertFire>,
    /// How far the fires and the feed have been taken, in this daemon's
    /// numbering.
    cursors: Cursors,
    /// Newest first.
    feed: VecDeque<LogLine>,
    feed_live: bool,
    voices: Option<bool>,
    notes: [bool; 2],
    tasks: Vec<Task<()>>,
    /// The last trigger import (GINA or EQLogParser): what it brought in, and what did not come over
    /// whole. Shown until dismissed.
    imported: Option<(String, Vec<String>)>,
    /// Its own slot, not [`Self::track`]'s: it waits on a file dialog for as
    /// long as you take, and the feed's polls would push it out of a
    /// short list, which cancels it.
    importing: Option<Task<()>>,
    /// The same, for the export's save dialog.
    exporting: Option<Task<()>>,
    /// The folders opened in the list, by path. Closed until opened, so an
    /// import of hundreds of triggers is a short list of folders.
    open: HashSet<String>,
    _poll: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

fn input(
    window: &mut Window,
    cx: &mut Context<AlertsView>,
    placeholder: &str,
    value: &str,
) -> Entity<InputState> {
    let (p, v) = (placeholder.to_string(), value.to_string());
    cx.new(|cx| InputState::new(window, cx).placeholder(p).default_value(v))
}

impl AlertsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (prefs, prefs_error) = Prefs::load();
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(prefs.volume as f32)
        });
        // Saved on release, not while dragging.
        let subs = vec![
            cx.subscribe(&volume, |v: &mut Self, _, ev: &SliderEvent, cx| {
                if let SliderEvent::Release(val) = ev {
                    v.prefs.volume = val.start().round().clamp(0., 100.) as u32;
                    v.prefs_error = v.prefs.save();
                    cx.notify();
                }
            }),
        ];
        let inputs = Inputs {
            name: input(window, cx, "Charm broke", ""),
            text: input(window, cx, "Your charm spell has worn off", ""),
            pattern: input(window, cx, r"hits YOU for (\d{3,})", ""),
            seconds: input(window, cx, "", "30"),
            subject: input(window, cx, "any", ""),
            cooldown: input(window, cx, "", "10"),
            timer: input(window, cx, "", "0"),
            say: input(window, cx, "words to say (defaults to the name)", ""),
        };
        // Whether speech can be heard, asked once and off the UI thread.
        let voices = cx.spawn(async move |this, cx| {
            let ok = cx
                .background_spawn(async { crate::sound::voices_available() })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.voices = Some(ok);
                cx.notify();
            });
        });
        AlertsView {
            api: None,
            visible: false,
            rules: Vec::new(),
            loaded: false,
            status: String::new(),
            editing: None,
            editing_label: String::new(),
            kind: Kind::Contains,
            signal: SignalKind::CharmBroken,
            sound: Sound::Chime,
            speak: false,
            inputs,
            prefs,
            prefs_error,
            volume,
            fires: Vec::new(),
            cursors: Cursors::default(),
            feed: VecDeque::new(),
            feed_live: true,
            voices: None,
            notes: [false; 2],
            tasks: vec![voices],
            imported: None,
            importing: None,
            exporting: None,
            open: HashSet::new(),
            _poll: None,
            _subs: subs,
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        // A different daemon counts from one again; what it says is news even
        // where its numbers are below the old one's.
        if let Some(a) = &api
            && self.cursors.attach(a.client.hello().pid)
        {
            self.feed.clear();
        }
        self.api = api;
        self._poll = self.api.as_ref().map(|_| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(FEED_POLL).await;
                    if this.update(cx, |v, cx| v.poll_feed(cx)).is_err() {
                        break;
                    }
                }
            })
        });
        cx.notify();
    }

    /// The tab opened or closed. Opening it fetches the rules and the feed.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let opened = visible && !self.visible;
        self.visible = visible;
        if opened {
            self.load(cx);
            self.poll_feed(cx);
        }
    }

    fn track(&mut self, t: Task<()>) {
        self.tasks.push(t);
        if self.tasks.len() > 8 {
            self.tasks.drain(..self.tasks.len() - 8);
        }
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.load_noting(None, cx);
    }

    /// Load the list, and keep `note` (a save or delete that failed) in the
    /// status line rather than clearing it.
    fn load_noting(&mut self, note: Option<String>, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.track(cx.spawn(async move |this, cx| {
            let got = api.get::<AlertsReply>("/api/alerts".to_string()).await;
            let _ = this.update(cx, |v, cx| {
                match got {
                    Ok(r) => {
                        v.rules = r.rules;
                        v.loaded = true;
                        v.status = list_status(r.persisted, note);
                    }
                    Err(_) => v.status = "daemon not reachable".into(),
                }
                cx.notify();
            });
        }));
    }

    fn poll_feed(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        let since = self.cursors.line_seq;
        let asked = self.cursors.daemon;
        self.track(cx.spawn(async move |this, cx| {
            let Ok(r) = api
                .get::<LinesReply>(format!("/api/lines?since={since}"))
                .await
            else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                // An answer from a daemon since replaced is not this one's.
                if v.cursors.daemon != asked {
                    return;
                }
                let was = v.feed_live;
                v.feed_live = r.live;
                if let Some(last) = r.lines.last() {
                    v.cursors.line_seq = v.cursors.line_seq.max(last.seq);
                    for l in r.lines {
                        v.feed.push_front(l);
                    }
                    v.feed.truncate(FEED_MAX);
                    cx.notify();
                } else if was != v.feed_live {
                    cx.notify();
                }
            });
        }));
    }

    /// A snapshot arrived, whichever tab is open: play what is new, and
    /// return it, for the overlay to show.
    pub fn on_fires(
        &mut self,
        fires: Vec<AlertFire>,
        seq: u64,
        cx: &mut Context<Self>,
    ) -> Vec<AlertFire> {
        let fresh = self.cursors.fresh(fires, seq);
        let shown = fresh.clone();
        if !fresh.is_empty() {
            let gain = self.prefs.gain();
            // With no voice to speak it, a spoken alert that makes no sound
            // of its own would be silence: an imported trigger usually only
            // speaks. It chimes instead.
            let mute_voice = self.voices == Some(false);
            for f in &fresh {
                let sound = if mute_voice && f.say.is_some() && f.sound == Sound::None {
                    Sound::Chime
                } else {
                    f.sound
                };
                crate::sound::play(sound, gain);
                if let Some(say) = f.say.as_ref().filter(|_| !mute_voice) {
                    // A failure is on stderr; an alert firing is no moment
                    // for a dialog.
                    let _ = crate::sound::speak(say, gain);
                }
            }
            for f in fresh {
                self.fires.insert(0, f);
            }
            self.fires.truncate(FIRES_MAX);
            cx.notify();
        }
        shown
    }

    fn value(&self, i: &Entity<InputState>, cx: &App) -> String {
        i.read(cx).value().to_string()
    }

    fn set(&self, i: &Entity<InputState>, v: &str, window: &mut Window, cx: &mut Context<Self>) {
        let v = v.to_string();
        i.update(cx, |s, cx| s.set_value(v, window, cx));
    }

    fn blank(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = None;
        self.editing_label = "— new".into();
        for (i, v) in [
            (&self.inputs.name, ""),
            (&self.inputs.text, ""),
            (&self.inputs.pattern, ""),
            (&self.inputs.seconds, "30"),
            (&self.inputs.subject, ""),
            (&self.inputs.cooldown, "10"),
            (&self.inputs.timer, ""),
            (&self.inputs.say, ""),
        ] {
            self.set(i, v, window, cx);
        }
        self.kind = Kind::Contains;
        self.signal = SignalKind::CharmBroken;
        self.sound = Sound::Chime;
        self.speak = false;
        cx.notify();
    }

    fn edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.rules.iter().find(|r| r.id == id).cloned() else {
            return;
        };
        self.editing = Some(r.id.clone());
        self.editing_label = match &r.error {
            Some(e) => format!("— will never fire: {}", e.lines().next().unwrap_or("")),
            None => String::new(),
        };
        let (kind, text, pattern, signal, seconds, subject) = match &r.trigger {
            Trigger::Contains { text } => (
                Kind::Contains,
                text.clone(),
                String::new(),
                SignalKind::CharmBroken,
                30,
                None,
            ),
            Trigger::Pattern { pattern } => (
                Kind::Pattern,
                String::new(),
                pattern.clone(),
                SignalKind::CharmBroken,
                30,
                None,
            ),
            Trigger::Signal { kind, name } => (
                Kind::Signal,
                String::new(),
                String::new(),
                *kind,
                30,
                name.clone(),
            ),
            Trigger::BuffExpiring { seconds, name } => (
                Kind::BuffExpiring,
                String::new(),
                String::new(),
                SignalKind::CharmBroken,
                *seconds,
                name.clone(),
            ),
        };
        self.kind = kind;
        self.signal = signal;
        self.sound = r.sound;
        self.speak = r.speak;
        let timer = if r.timer > 0 {
            r.timer.to_string()
        } else {
            String::new()
        };
        let (n, t, p, sec, sub, cd, say) = (
            r.name.clone(),
            text,
            pattern,
            seconds.to_string(),
            subject.unwrap_or_default(),
            r.cooldown.to_string(),
            r.say.clone().unwrap_or_default(),
        );
        self.set(&self.inputs.name.clone(), &n, window, cx);
        self.set(&self.inputs.text.clone(), &t, window, cx);
        self.set(&self.inputs.pattern.clone(), &p, window, cx);
        self.set(&self.inputs.seconds.clone(), &sec, window, cx);
        self.set(&self.inputs.subject.clone(), &sub, window, cx);
        self.set(&self.inputs.cooldown.clone(), &cd, window, cx);
        self.set(&self.inputs.timer.clone(), &timer, window, cx);
        self.set(&self.inputs.say.clone(), &say, window, cx);
        cx.notify();
    }

    /// Start a `contains` rule from a line the player just watched go past.
    fn start_from_line(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.blank(window, cx);
        self.kind = Kind::Contains;
        self.set(&self.inputs.text.clone(), &text, window, cx);
        self.set(&self.inputs.name.clone(), &line_name(&text), window, cx);
        // Focused, with the whole line selected to trim down.
        self.inputs.text.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
    }

    fn trigger(&self, cx: &App) -> Trigger {
        let name =
            Some(self.value(&self.inputs.subject, cx).trim().to_string()).filter(|s| !s.is_empty());
        match self.kind {
            Kind::Contains => Trigger::Contains {
                text: self.value(&self.inputs.text, cx),
            },
            Kind::Pattern => Trigger::Pattern {
                pattern: self.value(&self.inputs.pattern, cx),
            },
            Kind::Signal => Trigger::Signal {
                kind: self.signal,
                name,
            },
            Kind::BuffExpiring => Trigger::BuffExpiring {
                seconds: parse_int(&self.value(&self.inputs.seconds, cx))
                    .filter(|&n| n != 0)
                    .unwrap_or(30)
                    .max(1),
                name,
            },
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.value(&self.inputs.name, cx).trim().to_string();
        if name.is_empty() {
            self.status = "an alert needs a name".into();
            cx.notify();
            return;
        }
        let trigger = self.trigger(cx);
        match &trigger {
            Trigger::Contains { text } if text.trim().is_empty() => {
                self.status = "an alert needs some text to look for".into();
                cx.notify();
                return;
            }
            Trigger::Pattern { pattern } if pattern.trim().is_empty() => {
                self.status = "an alert needs a pattern".into();
                cx.notify();
                return;
            }
            _ => {}
        }
        // Minted here and never reused, so a renamed rule keeps its place.
        let id = self.editing.clone().unwrap_or_else(new_id);
        let old = self.rules.iter().find(|r| r.id == id);
        let enabled = old.is_none_or(|r| r.enabled);
        // Editing an imported alert leaves it in its folder.
        let group = old.map(|r| r.group.clone()).unwrap_or_default();
        let rule = AlertRule {
            id: id.clone(),
            name,
            enabled,
            trigger,
            sound: self.sound,
            speak: self.speak,
            say: Some(self.value(&self.inputs.say, cx).trim().to_string())
                .filter(|s| !s.is_empty()),
            cooldown: parse_int(&self.value(&self.inputs.cooldown, cx))
                .unwrap_or(0)
                .max(0),
            timer: parse_int(&self.value(&self.inputs.timer, cx))
                .unwrap_or(0)
                .clamp(0, 24 * 3600) as u32,
            group,
            error: None,
        };
        self.put(rule, Some(id), window, cx);
    }

    /// Pick a GINA package or XML file, or an EQLogParser export, and add its
    /// triggers as alerts. See [`crate::gina`] and [`crate::eqlogparser`]. Each is posted as any rule saved here is; one that
    /// fails is counted, not fatal.
    fn import_gina(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        // What is already here, so the report can say how many of the
        // import replaced alerts from an earlier one rather than adding.
        let existing: HashSet<String> = self.rules.iter().map(|r| r.id.clone()).collect();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        self.importing = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = cx
                .background_spawn({
                    let path = path.clone();
                    async move { crate::gina::read_file(&path) }
                })
                .await;
            let file = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let report = match read {
                Err(e) => (format!("{file}: {e}"), Vec::new()),
                Ok(got) => {
                    let mut failed = Vec::new();
                    // Counted by id: the import gives every trigger its own,
                    // and what is counted is what is now there.
                    let mut saved = HashSet::new();
                    for rule in &got.rules {
                        let body = serde_json::to_value(rule).unwrap_or_default();
                        match api.post_json("/api/alerts".to_string(), body).await {
                            Ok(()) => {
                                saved.insert(rule.id.as_str());
                            }
                            Err(e) => failed.push(format!("{}: not saved ({e})", rule.name)),
                        }
                    }
                    let replaced = saved.iter().filter(|id| existing.contains(**id)).count();
                    let mut notes = failed;
                    notes.extend(got.notes);
                    (
                        import_report(saved.len(), replaced, got.groups, &file),
                        notes,
                    )
                }
            };
            let _ = this.update(cx, |v, cx| {
                v.imported = Some(report);
                v.load(cx);
            });
        }));
    }

    /// Save every alert as a GINA package, for someone using GINA. See
    /// [`crate::gina::to_package`]. Its report shows where the import's does.
    fn export_gina(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rules = self.rules.clone();
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| ".".into());
        let rx = cx.prompt_for_new_path(&home, Some("norrlog-alerts.gtp"));
        self.exporting = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else {
                return;
            };
            let file = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let wrote = cx
                .background_spawn(async move {
                    let pkg = crate::gina::to_package(&rules)?;
                    std::fs::write(&path, &pkg.bytes).map_err(|e| e.to_string())?;
                    Ok::<_, String>(pkg)
                })
                .await;
            let report = match wrote {
                Err(e) => (format!("{file}: {e}"), Vec::new()),
                Ok(pkg) => (
                    format!(
                        "Exported {} trigger{} to {file}, in a group called {}",
                        pkg.triggers,
                        if pkg.triggers == 1 { "" } else { "s" },
                        crate::gina::EXPORT_GROUP,
                    ),
                    pkg.notes,
                ),
            };
            let _ = this.update(cx, |v, cx| {
                v.imported = Some(report);
                cx.notify();
            });
        }));
    }

    /// POST a rule, reload, and (when `then_edit`) open it in the editor.
    fn put(
        &mut self,
        rule: AlertRule,
        then_edit: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(api) = self.api.clone() else { return };
        let body = serde_json::to_value(&rule).unwrap_or_default();
        self.track(cx.spawn_in(window, async move |this, cx| {
            let got = api.post_json("/api/alerts".to_string(), body).await;
            let reloaded = match &got {
                Ok(()) => api.get::<AlertsReply>("/api/alerts".to_string()).await.ok(),
                Err(_) => None,
            };
            let _ = this.update_in(cx, |v, window, cx| {
                match got {
                    Err(e) => v.status = e,
                    Ok(()) => {
                        v.status.clear();
                        if let Some(r) = reloaded {
                            v.rules = r.rules;
                            if !r.persisted {
                                v.status =
                                    "no database — alerts will be lost when the app closes".into();
                            }
                        }
                        if let Some(id) = then_edit {
                            v.edit(&id, window, cx);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Save several alerts, then load the list once: a folder's checkbox
    /// turns a hundred on or off, and a reload after each would be a
    /// hundred reloads.
    fn put_many(&mut self, rules: Vec<AlertRule>, window: &mut Window, cx: &mut Context<Self>) {
        if rules.is_empty() {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        self.track(cx.spawn_in(window, async move |this, cx| {
            let mut failed = 0;
            for r in &rules {
                let body = serde_json::to_value(r).unwrap_or_default();
                if api
                    .post_json("/api/alerts".to_string(), body)
                    .await
                    .is_err()
                {
                    failed += 1;
                }
            }
            let _ = this.update(cx, |v, cx| {
                let note =
                    (failed > 0).then(|| format!("{failed} of {} alerts not saved", rules.len()));
                v.load_noting(note, cx);
            });
        }));
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.editing.clone() else {
            self.blank(window, cx);
            return;
        };
        let Some(api) = self.api.clone() else { return };
        self.blank(window, cx);
        self.track(cx.spawn(async move |this, cx| {
            // A refusal stays on screen: the rule is still listed after the
            // reload, and the status line says why.
            let got = api
                .post_json(
                    "/api/alerts/delete".to_string(),
                    serde_json::json!({ "id": id }),
                )
                .await;
            let _ = this.update(cx, |v, cx| v.load_noting(got.err(), cx));
        }));
    }

    /// Deliberately audible even when muted: you pressed the button. A
    /// voice that could not be started is said in the tab.
    fn hear(&mut self, cx: &mut Context<Self>) {
        let gain = self.prefs.gain().max(0.2);
        crate::sound::play(self.sound, gain);
        if self.speak {
            let say = self.value(&self.inputs.say, cx);
            let text = if say.is_empty() {
                self.value(&self.inputs.name, cx)
            } else {
                say
            };
            if let Err(e) = crate::sound::speak(&text, gain) {
                self.status = format!("speech: {e}");
                cx.notify();
            }
        }
    }
}

/// The status line after the list loads: a failed save or delete if there
/// was one, since the reload must not wipe it; else whether rules last.
/// The import's headline: how many alerts it left, and how many of those
/// replaced ones an earlier import of the same triggers had made.
fn import_report(saved: usize, replaced: usize, groups: usize, file: &str) -> String {
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let again = if replaced > 0 {
        format!(" ({replaced} replacing earlier imports)")
    } else {
        String::new()
    };
    format!(
        "Imported {saved} trigger{}{again} from {groups} group{} in {file}",
        s(saved),
        s(groups)
    )
}

fn list_status(persisted: bool, note: Option<String>) -> String {
    match note {
        Some(n) => n,
        None if persisted => String::new(),
        None => "no database — alerts will be lost when the app closes".into(),
    }
}

const RULES_NOTE: &str = "Sounds play in this window, so the app has to be running — but it does not have to be in \
    front. Alerts stay silent while the log is being read at startup; only what happens after that makes a noise. \
    A pattern can name what it catches, as (?<who>.+?), and the name and the words to say can quote it as {who}; \
    {C} is you. Import triggers brings them in from a GINA package (.gtp), GINA's own XML or an EQLogParser \
    export (.tgf.gz), tokens and countdowns included, and lists anything that did not come over whole. Export GINA writes your alerts as a \
    package someone using GINA can import, and lists what GINA has no room for.";
const FEED_NOTE: &str = "The last few hundred lines, newest first. Click one to build an alert from it — the text is \
    filled in for you, and you trim it down to the part that matters. Where a typed happening covers the same \
    ground, prefer it: \"a charm broke\" survives wording the client varies, a substring does not.";
const NO_VOICES: &str = "No speech voices are installed, so a spoken alert chimes instead of speaking. On \
    Linux, install speech-dispatcher and a voice such as espeak-ng.";

impl Render for AlertsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = h_flex()
            .gap_3()
            .flex_wrap()
            .child(
                Button::new("al-new")
                    .label("New alert")
                    .small()
                    .on_click(cx.listener(|v, _, window, cx| v.blank(window, cx))),
            )
            .child(
                Checkbox::new("al-mute")
                    .label("Mute everything")
                    .checked(self.prefs.mute)
                    .on_click(cx.listener(|v, checked: &bool, _, cx| {
                        v.prefs.mute = *checked;
                        v.prefs_error = v.prefs.save();
                        cx.notify();
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child("Volume")
                    .child(div().w(px(110.)).child(Slider::new(&self.volume))),
            )
            .child(
                Button::new("al-gina")
                    .label("Import triggers…")
                    .small()
                    .ghost()
                    .tooltip("Triggers from GINA (.gtp or its XML) or EQLogParser (.tgf.gz)")
                    .on_click(cx.listener(|v, _, window, cx| v.import_gina(window, cx))),
            )
            .child(
                Button::new("al-gina-out")
                    .label("Export GINA…")
                    .small()
                    .ghost()
                    .disabled(self.rules.is_empty())
                    .tooltip("Every alert as a GINA package (.gtp), to share")
                    .on_click(cx.listener(|v, _, window, cx| v.export_gina(window, cx))),
            )
            .when_some(self.prefs_error.clone(), |el, e| el.child(dim(e)))
            .child(dim(self.status.clone()));
        let toolbar = v_flex().gap_2().child(toolbar).when_some(
            self.imported.as_ref(),
            |d, (head, notes)| {
                const SHOWN: usize = 8;
                d.child(
                    v_flex()
                        .gap_1()
                        .p_2()
                        .rounded(px(5.))
                        .bg(hex(PANEL_2))
                        .child(
                            h_flex()
                                .justify_between()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(head.clone()))
                                .child(
                                    Button::new("al-gina-close")
                                        .label("Dismiss")
                                        .xsmall()
                                        .ghost()
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.imported = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .children(notes.iter().take(SHOWN).map(|n| dim(n.clone()).text_sm()))
                        .when(notes.len() > SHOWN, |d| {
                            d.child(dim(format!("and {} more", notes.len() - SHOWN)).text_sm())
                        }),
                )
            },
        );
        let count = (!self.rules.is_empty()).then(|| format!("— {}", self.rules.len()));
        let fired = (!self.fires.is_empty()).then(|| format!("— {}", self.fires.len()));
        let left = card_suffixed("Alerts", count)
            .child(self.render_rules(cx))
            .child(note(
                "al-note",
                self.notes[0],
                RULES_NOTE,
                cx.listener(|v, _, _, cx| {
                    v.notes[0] = !v.notes[0];
                    cx.notify();
                }),
            ))
            .child(
                h_flex()
                    .mt_2()
                    .gap_1()
                    .items_baseline()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(MUTED))
                            .child("WENT OFF"),
                    )
                    .when_some(fired, |d, f| d.child(dim(f).text_sm())),
            )
            .child(if self.fires.is_empty() {
                empty("Nothing yet this session")
            } else {
                v_flex().gap_1().children(self.fires.iter().map(|f| {
                    bar_row(
                        0.,
                        fill(ROW),
                        h_flex()
                            .gap_2()
                            .child(f.name.clone())
                            .child(dim(f.detail.clone())),
                        dim(when_short(Some(f.at))),
                    )
                }))
            });
        let label = (!self.editing_label.is_empty()).then(|| self.editing_label.clone());
        let right = card_suffixed("Alert", label).child(self.render_form(cx));
        let feed_state = (!self.feed_live)
            .then(|| "— still reading the log; lines appear once it is following live".to_string());
        let feed = card_suffixed("Log", feed_state)
            .child(self.render_feed(cx))
            .child(note(
                "al-feed-note",
                self.notes[1],
                FEED_NOTE,
                cx.listener(|v, _, _, cx| {
                    v.notes[1] = !v.notes[1];
                    cx.notify();
                }),
            ));
        div()
            .id("alerts-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_3()
                    .child(toolbar)
                    .child(split(left, right))
                    .child(feed),
            )
    }
}

impl AlertsView {
    fn render_rules(&self, cx: &mut Context<Self>) -> Div {
        if !self.loaded {
            return div();
        }
        if self.rules.is_empty() {
            return empty("No alerts yet. Click a log line below to make one.");
        }
        let tree = Folder::of(&self.rules);
        let mut rows = Vec::new();
        self.folder_rows(&tree, 0, &mut rows, cx);
        v_flex().gap_1().children(rows)
    }

    /// A folder's alerts, then its folders, each folder a row that opens it
    /// with everything inside indented under it.
    fn folder_rows(
        &self,
        f: &Folder,
        depth: usize,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for &i in &f.rules {
            rows.push(self.rule_row(i, depth, cx));
        }
        for sub in &f.folders {
            let open = self.open.contains(&sub.key);
            let (total, on) = sub.counts(&self.rules);
            let (key, key2) = (sub.key.clone(), sub.key.clone());
            let ids = sub.all_rules();
            let name = h_flex()
                .gap_2()
                .pl(px(depth as f32 * 18.))
                .child(
                    Checkbox::new(SharedString::from(format!("al-fen-{key}")))
                        .checked(on > 0)
                        .on_click(cx.listener(move |v, checked: &bool, window, cx| {
                            cx.stop_propagation();
                            let rules: Vec<AlertRule> = ids
                                .iter()
                                .filter_map(|&i| v.rules.get(i))
                                .filter(|r| r.enabled != *checked)
                                .map(|r| AlertRule {
                                    enabled: *checked,
                                    ..r.clone()
                                })
                                .collect();
                            v.put_many(rules, window, cx);
                        })),
                )
                .child(
                    div()
                        .text_color(hex(MUTED))
                        .child(if open { "▾" } else { "▸" }),
                )
                .child(div().text_color(hex(TEXT)).child(sub.name.clone()));
            let count = if on == total {
                format!("{total}")
            } else {
                format!("{on} of {total} on")
            };
            rows.push(
                div()
                    .id(SharedString::from(format!("al-folder-{key}")))
                    .cursor_pointer()
                    .when(on == 0, |d| d.opacity(0.5))
                    .child(bar_row(0., fill(ROW), name, dim(count)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if !v.open.remove(&key2) {
                            v.open.insert(key2.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if open {
                self.folder_rows(sub, depth + 1, rows, cx);
            }
        }
    }

    fn rule_row(&self, i: usize, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let r = &self.rules[i];
        let on = self.editing.as_deref() == Some(r.id.as_str());
        let (id, rule) = (r.id.clone(), r.clone());
        let name = h_flex()
            .gap_2()
            .pl(px(depth as f32 * 18.))
            .child(
                Checkbox::new(SharedString::from(format!("al-en-{i}")))
                    .checked(r.enabled)
                    .on_click(cx.listener(move |v, checked: &bool, window, cx| {
                        cx.stop_propagation();
                        let mut r = rule.clone();
                        r.enabled = *checked;
                        v.put(r, None, window, cx);
                    })),
            )
            .child(r.name.clone())
            .when(r.error.is_some(), |d| {
                d.child(tag("broken", ENEMY).flex_none())
            })
            .when(r.sound == Sound::None && !r.speak, |d| {
                d.child(tag("silent", PET).flex_none())
            })
            .when(r.timer > 0, |d| {
                d.child(tag(format!("{}s timer", r.timer), ACCENT).flex_none())
            })
            .child(
                dim(summary(&r.trigger))
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis(),
            );
        div()
            .id(SharedString::from(format!("al-rule-{i}")))
            .cursor_pointer()
            .when(!r.enabled, |d| d.opacity(0.5))
            .child(bar_row(
                if on { 1. } else { 0. },
                fill(if on { ROW_YOU } else { ROW }),
                name,
                dim(if r.speak {
                    "spoken"
                } else {
                    sound_name(r.sound)
                }),
            ))
            .on_click(cx.listener(move |v, _, window, cx| v.edit(&id, window, cx)))
            .into_any_element()
    }

    fn render_form(&self, cx: &mut Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let field = |label: &str, el: AnyElement| {
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(hex(MUTED))
                        .child(label.to_string()),
                )
                .child(el)
        };
        let kind = self.kind;
        let w = this.clone();
        let kind_menu = Button::new("al-kind")
            .label(KINDS.iter().find(|k| k.0 == kind).map_or("", |k| k.1))
            .small()
            .w_full()
            .dropdown_menu(move |mut menu, _, _| {
                for &(k, label) in KINDS {
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(kind == k).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.kind = k;
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
        let signal = self.signal;
        let w = this.clone();
        let signal_menu = Button::new("al-signal")
            .label(SIGNALS.iter().find(|s| s.0 == signal).map_or("", |s| s.1))
            .small()
            .w_full()
            .dropdown_menu(move |mut menu, _, _| {
                for &(s, label) in SIGNALS {
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(signal == s).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.signal = s;
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
        let sound = self.sound;
        let w = this.clone();
        let sound_menu = Button::new("al-sound")
            .label(format!(
                "Sound: {}",
                SOUNDS.iter().find(|s| s.0 == sound).map_or("", |s| s.1)
            ))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for &(s, label) in SOUNDS {
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(sound == s).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.sound = s;
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
        let named = matches!(kind, Kind::Signal | Kind::BuffExpiring);
        v_flex()
            .gap_3()
            .child(field("Name (this is also what gets spoken)", Input::new(&self.inputs.name).small().into_any_element()))
            .child(field("Fire when", kind_menu.into_any_element()))
            .when(kind == Kind::Contains, |d| {
                d.child(
                    field("Text", Input::new(&self.inputs.text).small().into_any_element())
                        .child(hint("Case-insensitive. Any part of the line.")),
                )
            })
            .when(kind == Kind::Pattern, |d| {
                d.child(
                    field("Pattern (regular expression)", Input::new(&self.inputs.pattern).small().into_any_element())
                        .child(hint("Also case-insensitive. A pattern that will not compile is reported rather than ignored.")),
                )
            })
            .when(kind == Kind::Signal, |d| d.child(field("Happening", signal_menu.into_any_element())))
            .when(kind == Kind::BuffExpiring, |d| {
                d.child(field("Seconds left", div().w(px(90.)).child(Input::new(&self.inputs.seconds).small()).into_any_element()).child(hint(
                    "Warns once as the timer crosses this mark, and again only if the buff is recast. Auras and \
                     permanent effects are left alone: neither has a countdown worth watching.",
                )))
            })
            .when(named, |d| {
                d.child(
                    field("Only when it names (optional)", Input::new(&self.inputs.subject).small().into_any_element())
                        .child(hint("Part of the creature, item, buff or person's name.")),
                )
            })
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .child(sound_menu)
                    .child(Button::new("al-test").label("Hear it").small().on_click(cx.listener(|v, _, _, cx| v.hear(cx))))
                    .child(
                        h_flex()
                            .gap_2()
                            .child("Repeat after")
                            // Expiry warnings are edge-triggered: a cooldown would only confuse.
                            .child(div().w(px(70.)).child(Input::new(&self.inputs.cooldown).small().disabled(kind == Kind::BuffExpiring)))
                            .child("s"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child("Count down")
                            .child(div().w(px(70.)).child(Input::new(&self.inputs.timer).small()))
                            .child("s on the overlay"),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(Checkbox::new("al-speak").label("Say it out loud").checked(self.speak).on_click(cx.listener(
                        |v, checked: &bool, _, cx| {
                            v.speak = *checked;
                            cx.notify();
                        },
                    )))
                    .child(Input::new(&self.inputs.say).small())
                    .when(self.voices == Some(false), |d| d.child(hint(NO_VOICES))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(Button::new("al-save").label("Save").small().primary().on_click(cx.listener(|v, _, window, cx| v.save(window, cx))))
                    .child(Button::new("al-delete").label("Delete").small().on_click(cx.listener(|v, _, window, cx| v.delete(window, cx)))),
            )
    }

    fn render_feed(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.feed.is_empty() {
            return div().into_any_element();
        }
        let mono = cx.theme().mono_font_family.clone();
        div()
            .id("al-feed")
            .max_h(px(352.))
            .overflow_y_scrollbar()
            .font_family(mono)
            .text_sm()
            .child(
                v_flex()
                    .gap(px(2.))
                    .children(self.feed.iter().enumerate().map(|(i, l)| {
                        let text = l.text.clone();
                        h_flex()
                            .id(SharedString::from(format!("al-line-{i}")))
                            .justify_between()
                            .gap_3()
                            .px(px(7.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(hex(PANEL_2))
                            .cursor_pointer()
                            .hover(|d| d.bg(wash(ACCENT, 0.12)))
                            .child(div().min_w_0().child(l.text.clone()))
                            .child(dim(when_short(Some(l.at))).flex_none())
                            .on_click(cx.listener(move |v, _, window, cx| {
                                v.start_from_line(text.clone(), window, cx)
                            }))
                    })),
            )
            .into_any_element()
    }
}

/// The rule list's one-line account of a trigger.
/// The alerts as their folders nest them. Indexes into the rule list, so a
/// row can still find its rule; first-seen order, as the list is.
#[derive(Default)]
struct Folder {
    name: String,
    /// The path to it, joined, which no folder name contains.
    key: String,
    rules: Vec<usize>,
    folders: Vec<Folder>,
}

impl Folder {
    fn of(rules: &[AlertRule]) -> Folder {
        let mut root = Folder::default();
        for (i, r) in rules.iter().enumerate() {
            let mut at = &mut root;
            for name in &r.group {
                let key = if at.key.is_empty() {
                    name.clone()
                } else {
                    format!("{}\u{1f}{name}", at.key)
                };
                let n = match at.folders.iter().position(|f| f.name == *name) {
                    Some(n) => n,
                    None => {
                        at.folders.push(Folder {
                            name: name.clone(),
                            key,
                            ..Default::default()
                        });
                        at.folders.len() - 1
                    }
                };
                at = &mut at.folders[n];
            }
            at.rules.push(i);
        }
        root
    }

    /// Every alert in it, its folders' too.
    fn all_rules(&self) -> Vec<usize> {
        let mut out = self.rules.clone();
        for f in &self.folders {
            out.extend(f.all_rules());
        }
        out
    }

    /// How many alerts it holds, and how many of those are on.
    fn counts(&self, rules: &[AlertRule]) -> (usize, usize) {
        let all = self.all_rules();
        let on = all.iter().filter(|&&i| rules[i].enabled).count();
        (all.len(), on)
    }
}

fn summary(t: &Trigger) -> String {
    match t {
        Trigger::Contains { text } => format!("line contains “{text}”"),
        Trigger::Pattern { pattern } => format!("line matches /{pattern}/"),
        Trigger::Signal { kind, name } => match name {
            Some(n) => format!("{} · {n}", signal_label(*kind)),
            None => signal_label(*kind).to_string(),
        },
        Trigger::BuffExpiring { seconds, name } => {
            format!("{} under {seconds}s", name.as_deref().unwrap_or("any buff"))
        }
    }
}

/// A first guess at a name for a rule made from a line: the line itself,
/// or its first 40 characters trimmed and an ellipsis.
fn line_name(text: &str) -> String {
    if text.chars().count() > 40 {
        format!("{}…", text.chars().take(40).collect::<String>().trim())
    } else {
        text.to_string()
    }
}

/// JavaScript's `parseInt(s, 10)`: leading whitespace, a sign, digits.
fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let n: i64 = digits.parse().ok()?;
    Some(if neg { -n } else { n })
}

/// `a` and the time in base 36, as the renderer mints ids.
fn new_id() -> String {
    let mut n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut out = Vec::new();
    while n > 0 {
        out.push(std::char::from_digit((n % 36) as u32, 36).unwrap());
        n /= 36;
    }
    out.reverse();
    format!("a{}", out.into_iter().collect::<String>())
}

/// How far the fires and the log feed have been taken.
///
/// Both are numbered by the daemon from one, so the numbers mean something
/// only for the daemon that gave them. A daemon restarted (a log switch, a
/// port change, a crash) starts again from one, and a cursor carried over
/// would hide its first hundred alerts behind an old one's hundred.
#[derive(Default)]
struct Cursors {
    /// The daemon the numbers are from, by process id.
    daemon: Option<u32>,
    /// The highest fire played. `None` until the first snapshot.
    alert_seq: Option<u64>,
    line_seq: u64,
}

impl Cursors {
    /// Attached to `pid`. True when it is a different daemon, and the cursors
    /// were reset; a reconnect to the same one keeps them.
    fn attach(&mut self, pid: u32) -> bool {
        if self.daemon == Some(pid) {
            return false;
        }
        *self = Cursors {
            daemon: Some(pid),
            ..Default::default()
        };
        true
    }

    /// The fires not yet played. The first snapshot from a daemon only sets
    /// the baseline: what fired before the app was looking is not played.
    fn fresh(&mut self, fires: Vec<AlertFire>, seq: u64) -> Vec<AlertFire> {
        let Some(played) = self.alert_seq else {
            self.alert_seq = Some(seq);
            return Vec::new();
        };
        self.alert_seq = Some(played.max(seq));
        fires.into_iter().filter(|f| f.seq > played).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AlertRule, Cursors, Folder, Sound, import_report, line_name, list_status, new_id,
        parse_int, summary,
    };

    /// A delete or save the daemon refused is still on screen after the
    /// reload that follows it; with nothing to report, the line says only
    /// whether rules outlast the app.
    #[test]
    fn a_refused_change_outlives_the_reload() {
        let refused = "Not deleted: the history database is unavailable".to_string();
        assert_eq!(list_status(true, Some(refused.clone())), refused);
        assert_eq!(list_status(false, Some(refused.clone())), refused);
        assert_eq!(list_status(true, None), "");
        assert!(list_status(false, None).contains("no database"));
    }

    /// Folders nest as the groups say, in the order first seen, and an
    /// alert with no group sits at the top.
    #[test]
    fn alerts_file_into_their_folders() {
        let rule = |id: &str, group: &[&str], enabled: bool| AlertRule {
            id: id.into(),
            name: id.into(),
            enabled,
            trigger: Trigger::Contains { text: id.into() },
            sound: Sound::Chime,
            speak: false,
            say: None,
            cooldown: 0,
            timer: 0,
            group: group.iter().map(|g| g.to_string()).collect(),
            error: None,
        };
        let rules = vec![
            rule("a", &["Raids", "2024"], true),
            rule("mine", &[], true),
            rule("b", &["Raids", "2020"], false),
            rule("c", &["Raids", "2024"], false),
            rule("d", &["Raids"], true),
        ];
        let t = Folder::of(&rules);
        assert_eq!(t.rules, [1]);
        assert_eq!(t.folders.len(), 1);
        let raids = &t.folders[0];
        assert_eq!(raids.rules, [4]);
        let names: Vec<_> = raids.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["2024", "2020"]);
        assert_eq!(raids.folders[0].rules, [0, 3]);
        assert_eq!(raids.counts(&rules), (4, 2));
        assert_ne!(raids.folders[0].key, raids.folders[1].key);
    }

    #[test]
    fn the_import_report_counts_what_it_left_and_what_it_replaced() {
        assert_eq!(
            import_report(1, 0, 1, "a.gtp"),
            "Imported 1 trigger from 1 group in a.gtp"
        );
        assert_eq!(
            import_report(5, 2, 3, "a.gtp"),
            "Imported 5 triggers (2 replacing earlier imports) from 3 groups in a.gtp"
        );
    }

    #[test]
    fn electrons_mute_and_volume_carry_over_once() {
        use super::Prefs;
        let d = std::env::temp_dir().join(format!("norrlog-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (new, old) = (d.join("alerts.json"), d.join("config.json"));
        let load = || Prefs::load_from(&new, Some(&old)).0;

        assert!(
            !load().mute && load().volume == 70,
            "neither file: the defaults"
        );
        std::fs::write(&old, r#"{"alertMute":true,"alertVolume":12}"#).unwrap();
        let p = load();
        assert!(p.mute && p.volume == 12);
        assert!(new.exists(), "saved as this app's own");
        std::fs::write(&old, r#"{"alertMute":false,"alertVolume":0}"#).unwrap();
        assert!(load().mute, "this app's own file wins once there is one");
        std::fs::remove_file(&new).unwrap();
        assert_eq!(load().gain(), 0., "volume 0 is silence");
        std::fs::remove_file(&new).unwrap();
        std::fs::write(&old, r#"{"alertVolume":250}"#).unwrap();
        assert_eq!(load().volume, 100, "clamped");
        std::fs::write(&new, "{not json").unwrap();
        std::fs::write(&old, "{}").unwrap();
        assert!(
            load().mute,
            "an unreadable file is not taken as permission to ring"
        );
        assert_eq!(
            std::fs::read_to_string(&new).unwrap(),
            "{not json",
            "and is not overwritten"
        );
        std::fs::remove_dir_all(&d).ok();
    }

    /// Only a missing file is "no preference yet". Any other read error
    /// leaves alerts silent and says why, whatever the Electron app had,
    /// and the file is not replaced.
    #[test]
    fn an_unreadable_prefs_file_stays_silent_and_is_reported() {
        use super::Prefs;
        let d = std::env::temp_dir().join(format!("norrlog-prefs-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let old = d.join("config.json");
        std::fs::write(&old, r#"{"alertMute":false,"alertVolume":90}"#).unwrap();

        // A directory where the file should be: a read error that is not
        // NotFound, on every platform and for every user.
        let dir = d.join("alerts.json");
        std::fs::create_dir_all(&dir).unwrap();
        let (p, err) = Prefs::load_from(&dir, Some(&old));
        assert!(p.mute, "a read error is not permission to ring");
        assert!(err.is_some(), "and is reported");
        assert!(dir.is_dir(), "nothing was written over it");

        let bad = d.join("bad.json");
        std::fs::write(&bad, "{not json").unwrap();
        let (p, err) = Prefs::load_from(&bad, Some(&old));
        assert!(
            p.mute,
            "the legacy unmute does not replace a muted, unreadable file"
        );
        assert!(err.is_some());

        // A write that cannot land is an error, not silence.
        let (p, _) = Prefs::load_from(&d.join("missing.json"), None);
        assert!(p.save_to(&dir).is_err(), "a directory in the way");
        let parent_is_file = d.join("config.json").join("alerts.json");
        assert!(
            p.save_to(&parent_is_file).is_err(),
            "a file where the folder goes"
        );
        std::fs::remove_dir_all(&d).ok();
    }

    /// Several windows saving at once each stage their own file, so no
    /// save renames another's half-written bytes into place.
    #[test]
    fn overlapping_saves_leave_a_whole_file() {
        use super::Prefs;
        let d = std::env::temp_dir().join(format!("norrlog-prefs-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("alerts.json");
        std::thread::scope(|s| {
            for i in 0..8u32 {
                let path = &path;
                s.spawn(move || {
                    for _ in 0..50 {
                        let p = Prefs {
                            mute: i % 2 == 0,
                            volume: i * 10,
                        };
                        p.save_to(path).unwrap();
                    }
                });
            }
        });
        let (p, err) = Prefs::load_from(&path, None);
        assert!(err.is_none(), "the file parses");
        assert_eq!(p.mute, p.volume % 20 == 0, "and is one writer's whole save");
        let left: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != "alerts.json")
            .collect();
        assert!(left.is_empty(), "no staging files left behind");
        std::fs::remove_dir_all(&d).ok();
    }

    fn fire(seq: u64) -> norrlog_api::AlertFire {
        serde_json::from_value(serde_json::json!({
            "seq": seq, "at": 0, "rule_id": "r", "name": "n", "detail": "", "sound": "chime"
        }))
        .unwrap()
    }

    #[test]
    fn a_new_daemons_alerts_play_though_its_numbers_start_again() {
        let mut c = Cursors::default();
        assert!(c.attach(10));
        assert!(
            c.fresh(vec![fire(100)], 100).is_empty(),
            "the first snapshot is the baseline"
        );
        assert_eq!(c.fresh(vec![fire(100), fire(101)], 101).len(), 1);
        c.line_seq = 5_000_000;
        assert!(
            !c.attach(10),
            "a reconnect to the same daemon keeps its place"
        );
        assert!(
            c.fresh(vec![fire(101)], 101).is_empty(),
            "and does not replay"
        );
        assert!(c.attach(11), "a restarted daemon");
        assert_eq!(c.line_seq, 0, "the feed starts from its first line");
        assert!(c.fresh(vec![], 0).is_empty());
        assert_eq!(c.fresh(vec![fire(1)], 1).len(), 1, "its first alert plays");
        assert!(c.fresh(vec![fire(1)], 1).is_empty(), "once");
    }
    use norrlog_api::{SignalKind, Trigger};

    #[test]
    fn summaries_names_and_numbers_read_as_the_renderer_writes_them() {
        assert_eq!(
            summary(&Trigger::Contains {
                text: "worn off".into()
            }),
            "line contains “worn off”"
        );
        assert_eq!(
            summary(&Trigger::Signal {
                kind: SignalKind::Tell,
                name: Some("Bob".into())
            }),
            "someone tells you · Bob"
        );
        assert_eq!(
            summary(&Trigger::BuffExpiring {
                seconds: 30,
                name: None
            }),
            "any buff under 30s"
        );
        assert_eq!(line_name("short"), "short");
        assert_eq!(
            line_name("Your charm spell has worn off, and it was a very long line"),
            "Your charm spell has worn off, and it wa…"
        );
        assert_eq!(parse_int(" 12s"), Some(12));
        assert_eq!(parse_int("-3"), Some(-3));
        assert_eq!(parse_int("x"), None);
        assert!(new_id().starts_with('a') && new_id().len() > 5);
    }
}
