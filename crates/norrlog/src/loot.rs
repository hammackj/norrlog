//! Loot: everything picked up, this session's haul and coin, and (as
//! their own tabs, for Legends) the mote ladder and the dungeon crawls,
//! with a drill-down per item.
//!
//! Like the renderer, the three lists are separate fetches with separate
//! caches. Opening the tab fetches the subtab showing (the renderer fetches
//! All whichever it is); Session fetches its own on selection; Motes reads both, so it draws from what is
//! cached and fetches both behind it. Snapshots refresh the visible one at
//! most every ten seconds.

use crate::api::{Api, query};
use crate::format::{when, when_short};
use crate::parts::{card, hint};
use crate::table::{self, Col, col, muted};
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::{ScrollableElement as _, Scrollbar};
use gpui_component::{Sizable, h_flex, v_flex};
use norrlog_api::{LootDetail, LootList, LootTally};
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(10);

const COLS: &[Col] = &[
    col("Item", None, false),
    col("Taken", Some(64.), true),
    col("Left", Some(52.), true),
    col("Dropped by", None, false),
    col("What happened to it", None, false),
    col("Sold for (pp)", Some(104.), true),
];

const SOURCE_COLS: &[Col] = &[
    col("Creature", None, false),
    col("Seen", Some(96.), true),
    col("Items", Some(64.), true),
    col("Kills seen", Some(84.), true),
    col("Per kill", Some(96.), true),
];

const ZONE_COLS: &[Col] = &[col("Zone", None, false), col("Seen", Some(64.), true)];

#[derive(Clone, Copy, PartialEq)]
enum Sub {
    All,
    Session,
    Coin,
    Motes,
    /// The Dungeon Crawls tab's only page.
    Crawls,
}

/// How the dungeon crawl table is ordered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CrawlSort {
    Runs,
    Motes,
    Fastest,
    PerHour,
}

const CRAWL_SORTS: &[(CrawlSort, &str)] = &[
    (CrawlSort::Runs, "Most runs"),
    (CrawlSort::Motes, "Most motes a run"),
    (CrawlSort::Fastest, "Fastest"),
    (CrawlSort::PerHour, "Most motes an hour"),
];

/// The crawl panel's two tables.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CrawlView {
    /// By dungeon and tier.
    Dungeons,
    /// Every run on its own.
    Runs,
    /// Dungeon and tier against level range.
    Levels,
}

/// A sort's name in `view`: most runs means newest first for single runs.
fn sort_label(sort: CrawlSort, view: CrawlView) -> &'static str {
    if sort == CrawlSort::Runs && view == CrawlView::Runs {
        return "Newest";
    }
    CRAWL_SORTS.iter().find(|s| s.0 == sort).map_or("", |s| s.1)
}

/// Minutes a run took, entering to completing.
fn run_minutes(r: &norrlog_api::CrawlRun) -> f64 {
    (r.completed - r.started).max(0) as f64 / 60.0
}

/// Motes an hour of one run; 0 when it took no time.
fn run_per_hour(r: &norrlog_api::CrawlRun) -> f64 {
    let m = run_minutes(r);
    if m > 0.0 {
        r.total_motes() as f64 * 60.0 / m
    } else {
        0.0
    }
}

/// Up the ladder, a tier's fragments after its motes.
pub(crate) fn mote_rank(a: &str, b: &str) -> std::cmp::Ordering {
    mote_tier(a)
        .cmp(&mote_tier(b))
        .then_with(|| is_fragment(a).cmp(&is_fragment(b)))
        .then_with(|| a.cmp(b))
}

/// One run's motes by tier, as "Major 10 · Major frag. 2".
pub(crate) fn run_tier_line(r: &norrlog_api::CrawlRun) -> String {
    let mut motes: Vec<(&String, &u64)> = r.motes.iter().collect();
    motes.sort_by(|a, b| mote_rank(a.0, b.0));
    motes
        .iter()
        .map(|(m, c)| format!("{} {c}", tier_word(m)))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Motes an hour of a group's runs; 0 when they took no time.
fn per_hour(g: &norrlog_api::CrawlGroup) -> f64 {
    if g.avg_minutes > 0.0 {
        g.avg_motes * 60.0 / g.avg_minutes
    } else {
        0.0
    }
}

/// Draws what the crawl panel shows as a PNG, off the UI thread.
type CrawlPicture = std::sync::Arc<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync>;

pub struct LootView {
    api: Option<Api>,
    /// The All table's place, for the scroll bar drawn beside it.
    all_scroll: UniformListScrollHandle,
    sub: Sub,
    all: Vec<LootTally>,
    all_error: Option<String>,
    session: Vec<LootTally>,
    session_start: i64,
    session_coin: u64,
    /// `/api/coin`, for the Coin subtab.
    coin: Option<norrlog_api::CoinReport>,
    /// `/api/crawls`, for the Motes subtab.
    crawls: Option<norrlog_api::CrawlReport>,
    /// The crawl table's filters and order. In memory only.
    crawl_tier: Option<u8>,
    crawl_zone: Option<String>,
    crawl_sort: CrawlSort,
    crawl_view: CrawlView,
    /// What the By level grid's cells show, and the rows hidden from it.
    crawl_metric: CrawlMetric,
    crawl_hidden: std::collections::BTreeSet<String>,
    /// What the last Copy image or Save image did: "image" or "saved", or
    /// why it failed.
    crawl_exported: Option<(&'static str, Result<&'static str, String>)>,
    /// How far back the motes table looks.
    crawl_since: Since,
    detail: Option<LootDetail>,
    search: Entity<InputState>,
    /// From the snapshot, for the mote rate.
    played_seconds: i64,
    sessions: u64,
    /// The Motes and Dungeon Crawls tabs: the same view, held on one page
    /// with no loot subtabs, for Legends. The Loot tab's own has neither.
    only: Option<Sub>,
    last_load: Option<Instant>,
    _tasks: Vec<Task<()>>,
    _subs: Vec<Subscription>,
}

impl LootView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search items…"));
        // Filters the cached list as you type; nothing is fetched.
        let subs = vec![cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                cx.notify();
            }
        })];
        LootView {
            api: None,
            all_scroll: UniformListScrollHandle::new(),
            sub: Sub::All,
            all: Vec::new(),
            all_error: None,
            session: Vec::new(),
            session_start: 0,
            session_coin: 0,
            coin: None,
            crawls: None,
            crawl_tier: None,
            crawl_zone: None,
            crawl_sort: CrawlSort::Runs,
            crawl_view: CrawlView::Dungeons,
            crawl_metric: CrawlMetric::PerHour,
            crawl_hidden: Default::default(),
            crawl_exported: None,
            crawl_since: Since::All,
            detail: None,
            search,
            played_seconds: 0,
            sessions: 0,
            only: None,
            last_load: None,
            _tasks: Vec::new(),
            _subs: subs,
        }
    }

    /// The Motes tab's view: the mote ladder and the dungeon crawls.
    pub fn new_motes(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut v = Self::new(window, cx);
        v.sub = Sub::Motes;
        v.only = Some(Sub::Motes);
        v
    }

    /// The Dungeon Crawls tab's view: every completed crawl, by tier.
    pub fn new_crawls(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut v = Self::new(window, cx);
        v.sub = Sub::Crawls;
        v.only = Some(Sub::Crawls);
        v
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        self.api = api;
        cx.notify();
    }

    /// Every item, for All and Motes.
    pub fn load_all(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let got = api.get::<LootList>("/api/loot".into()).await;
            let _ = this.update(cx, |v, cx| {
                match got {
                    Ok(l) => {
                        v.all = l.items;
                        v.all_error = None;
                    }
                    Err(e) => v.all_error = Some(e),
                }
                cx.notify();
            });
        }));
        self.trim_tasks();
    }

    /// This session's items. A failure is silent: the tab fills on the next
    /// refresh.
    fn load_session(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let Ok(l) = api.get::<LootList>("/api/loot?session=1".into()).await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.session = l.items;
                v.session_start = l.session_start;
                v.session_coin = l.session_coin_copper;
                cx.notify();
            });
        }));
        self.trim_tasks();
    }

    /// Coin this session and on file. A failure is silent.
    fn load_coin(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let Ok(c) = api.get::<norrlog_api::CoinReport>("/api/coin".into()).await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.coin = Some(c);
                cx.notify();
            });
        }));
        self.trim_tasks();
    }

    fn load_crawls(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.last_load = Some(Instant::now());
        self._tasks.push(cx.spawn(async move |this, cx| {
            let Ok(c) = api
                .get::<norrlog_api::CrawlReport>("/api/crawls".into())
                .await
            else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.crawls = Some(c);
                cx.notify();
            });
        }));
        self.trim_tasks();
    }

    /// Dungeon crawls by dungeon and tier.
    /// Copy image and Save image… for the crawl table as filtered, and
    /// what the last of them did.
    fn render_crawl_export(&self, make: CrawlPicture, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.render_picture_buttons("table", make, cx)
    }

    /// Copy image and Save image… for one of the tab's pictures: `which`
    /// is the table, the last run or the motes, each with its own state.
    fn render_picture_buttons(
        &self,
        which: &'static str,
        make: CrawlPicture,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use gpui_component::button::{Button, ButtonVariants as _};
        let mine = self
            .crawl_exported
            .as_ref()
            .filter(|(w, _)| *w == which)
            .map(|(_, r)| r);
        let done = |what: &str| matches!(mine, Some(Ok(w)) if *w == what);
        let (thing, file) = match which {
            "last" => ("the last run", "last-crawl.png"),
            "motes" => ("the motes, as filtered,", "crawl-motes.png"),
            _ => ("the table, as filtered,", "dungeon-crawls.png"),
        };
        let mut out = Vec::new();
        if let Some(Err(e)) = mine {
            out.push(
                div()
                    .text_xs()
                    .text_color(hex(ENEMY))
                    .child(e.clone())
                    .into_any_element(),
            );
        }
        for (label, save) in [("Copy image", false), ("Save image…", true)] {
            let id = SharedString::from(format!(
                "crawl-{which}-{}",
                if save { "save" } else { "copy" }
            ));
            let make = make.clone();
            let shown = if done(if save { "saved" } else { "image" }) {
                if save { "Saved" } else { "Copied" }
            } else {
                label
            };
            out.push(
                Button::new(id)
                    .label(shown)
                    .small()
                    .ghost()
                    .tooltip(if save {
                        format!("Save {thing} as a PNG")
                    } else {
                        format!("Copy {thing} as a picture to paste into chat")
                    })
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let make = make.clone();
                        let path = save.then(|| {
                            let dir = std::env::var_os("HOME")
                                .or_else(|| std::env::var_os("USERPROFILE"))
                                .map(std::path::PathBuf::from)
                                .unwrap_or_else(|| ".".into());
                            cx.prompt_for_new_path(&dir, Some(file))
                        });
                        // Detached: a save dialog can stay open as long as
                        // the user likes, and a dropped task would cancel it.
                        cx.spawn_in(window, async move |this, cx| {
                            let path = match path {
                                Some(rx) => match rx.await {
                                    Ok(Ok(Some(p))) => Some(p),
                                    _ => return,
                                },
                                None => None,
                            };
                            let made = cx
                                .background_spawn(async move {
                                    let png = make()?;
                                    if let Some(p) = &path {
                                        std::fs::write(p, &png).map_err(|e| e.to_string())?;
                                        return Ok(None);
                                    }
                                    // The system's tool where GPUI cannot
                                    // hold a picture; else GPUI's clipboard.
                                    match crate::meter_export::copy_png_natively(&png) {
                                        Some(done) => done.map(|()| None),
                                        None => Ok(Some(png)),
                                    }
                                })
                                .await;
                            let _ = this.update(cx, |v, cx| {
                                v.crawl_exported = Some((
                                    which,
                                    match made {
                                        Ok(_) if save => Ok("saved"),
                                        Ok(Some(png)) => {
                                            cx.write_to_clipboard(ClipboardItem::new_image(
                                                &Image::from_bytes(ImageFormat::Png, png),
                                            ));
                                            Ok("image")
                                        }
                                        Ok(None) => Ok("image"),
                                        Err(e) => Err(e),
                                    },
                                ));
                                cx.notify();
                            });
                        })
                        .detach();
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// All and a tab for each tier, D0 to D4 and any other seen, each with
    /// its run count.
    fn render_tier_tabs(&self, count: String, cx: &mut Context<Self>) -> Div {
        let every: &[norrlog_api::CrawlRun] = self
            .crawls
            .as_ref()
            .map(|c| c.every.as_slice())
            .unwrap_or(&[]);
        let picked = self.crawl_tier;
        let tab = |t: Option<u8>| {
            let n = every
                .iter()
                .filter(|r| t.is_none_or(|t| r.difficulty == t))
                .count();
            let label = t.map_or("All".to_string(), |t| format!("D{t}"));
            let on = picked == t;
            h_flex()
                .id(SharedString::from(format!("crawl-tier-{label}")))
                .gap_1()
                .px_3()
                .py_1()
                .rounded(px(5.))
                .cursor_pointer()
                .when(on, |d| d.bg(hex(PANEL_2)).text_color(hex(ACCENT)))
                .when(!on, |d| {
                    d.text_color(hex(MUTED))
                        .hover(|st| st.text_color(hex(TEXT)))
                })
                .child(label)
                .child(div().text_xs().text_color(hex(MUTED)).child(n.to_string()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.crawl_tier = t;
                    v.crawl_exported = None;
                    cx.notify();
                }))
        };
        h_flex()
            .gap_2()
            .flex_wrap()
            .children(crawl_tiers(every).into_iter().map(tab))
            .child(muted(count))
    }

    /// The Dungeon Crawls tab: what the chosen tier's runs add up to, the
    /// motes they gave by tier, then the table.
    fn render_crawl_page(&self, cx: &mut Context<Self>) -> (String, Div) {
        let every: &[norrlog_api::CrawlRun] = self
            .crawls
            .as_ref()
            .map(|c| c.every.as_slice())
            .unwrap_or(&[]);
        let runs: Vec<&norrlog_api::CrawlRun> = every
            .iter()
            .filter(|r| self.crawl_tier.is_none_or(|t| r.difficulty == t))
            .filter(|r| self.crawl_zone.as_deref().is_none_or(|z| r.zone == z))
            .collect();
        let t = crawl_totals(&runs);
        let count = format!("{} run{}", t.runs, if t.runs == 1 { "" } else { "s" });
        let crawls = self.render_crawls(cx);
        if t.runs == 0 {
            return (count, v_flex().gap_3().child(crawls));
        }
        let n = f64::from(t.runs);
        let best_note = t
            .best
            .as_ref()
            .map(|(_, zone, tier, at)| format!("{zone} D{tier} · {}", when(Some(*at))));
        let stats = h_flex()
            .gap_3()
            .flex_wrap()
            .child(stat(
                "Runs",
                t.runs.to_string(),
                Some(format!(
                    "{} dungeon{}",
                    t.dungeons,
                    if t.dungeons == 1 { "" } else { "s" }
                )),
            ))
            .child(stat(
                "Motes",
                t.motes.to_string(),
                Some(format!("{} a run", trim_avg(t.motes as f64 / n))),
            ))
            .child(stat(
                "Average run",
                run_time(t.minutes / n),
                t.fastest.map(|m| format!("fastest {}", run_time(m))),
            ))
            .child(stat(
                "Motes an hour",
                if t.minutes > 0.0 {
                    trim_avg(t.motes as f64 * 60.0 / t.minutes)
                } else {
                    "—".into()
                },
                Some(format!("over {} in crawls", run_time(t.minutes))),
            ))
            .child(stat(
                "Best run",
                t.best
                    .as_ref()
                    .map_or("—".to_string(), |b| format!("{} motes", b.0)),
                best_note,
            ));
        // The motes table looks back as far as its own filter says.
        let cutoff = self.crawl_since.cutoff(self.crawls.as_ref());
        let mruns: Vec<&norrlog_api::CrawlRun> = runs
            .iter()
            .copied()
            .filter(|r| cutoff.is_none_or(|c| r.completed >= c))
            .collect();
        let mt = crawl_totals(&mruns);
        let mn = f64::from(mt.runs.max(1));
        let picked = format!(
            "{}{}",
            self.crawl_tier
                .map_or("Every tier".to_string(), |t| format!("D{t}")),
            self.crawl_zone
                .as_ref()
                .map_or(String::new(), |z| format!(" · {z}"))
        );
        let max = mt.by_mote.iter().map(|m| m.1).max().unwrap_or(1).max(1) as f32;
        let rows = mt.by_mote.iter().map(|(name, total)| {
            h_flex()
                .relative()
                .justify_between()
                .gap_3()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .bg(hex(PANEL_2))
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(relative(*total as f32 / max))
                        .bg(wash(YOU, 0.22)),
                )
                .child(div().font_weight(FontWeight::MEDIUM).child(name.clone()))
                .child(
                    h_flex()
                        .gap(px(19.))
                        .flex_none()
                        .child(
                            div()
                                .min_w(px(70.))
                                .flex()
                                .justify_end()
                                .child(trim_avg(*total as f64 / mn)),
                        )
                        .child(
                            div()
                                .min_w(px(50.))
                                .flex()
                                .justify_end()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(total.to_string()),
                        ),
                )
        });
        let ladder = v_flex()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(hex(BORDER))
            .bg(hex(PANEL))
            .child(
                h_flex()
                    .justify_between()
                    .pr(px(9.))
                    .text_xs()
                    .text_color(hex(MUTED))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("MOTES FROM THESE RUNS"),
                            )
                            .children(SINCES.iter().map(|&(w, label)| {
                                let on = self.crawl_since == w;
                                div()
                                    .id(SharedString::from(format!("crawl-since-{label}")))
                                    .px_2()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .when(on, |d| d.bg(hex(PANEL_2)).text_color(hex(ACCENT)))
                                    .when(!on, |d| d.hover(|st| st.text_color(hex(TEXT))))
                                    .child(label)
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.crawl_since = w;
                                        v.crawl_exported = None;
                                        cx.notify();
                                    }))
                            }))
                            .child(format!(
                                "{} run{}",
                                mt.runs,
                                if mt.runs == 1 { "" } else { "s" }
                            ))
                            .when(mt.runs > 0, |d| {
                                d.children(self.render_picture_buttons(
                                    "motes",
                                    motes_picture(&mt, self.crawl_since, &picked),
                                    cx,
                                ))
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(19.))
                            .child(div().min_w(px(70.)).flex().justify_end().child("a run"))
                            .child(div().min_w(px(50.)).flex().justify_end().child("in all")),
                    ),
            )
            .child(v_flex().gap_1().children(rows))
            .when(mt.runs == 0, |d| {
                d.child(muted(format!(
                    "No run finished {}",
                    self.crawl_since.phrase()
                )))
            });
        let last = runs.iter().max_by_key(|r| r.completed).map(|r| {
            let card = last_run_card(r);
            let make: CrawlPicture =
                std::sync::Arc::new(move || crate::bestiary_export::png(&card));
            render_last_run(r, self.render_picture_buttons("last", make, cx))
        });
        (
            count,
            v_flex()
                .gap_3()
                .child(stats)
                .children(last)
                .child(ladder)
                .child(crawls),
        )
    }

    /// Dungeon and order for the crawl table; the tabs above pick the tier.
    fn render_crawl_filters(&self, all: &[norrlog_api::CrawlGroup], cx: &mut Context<Self>) -> Div {
        use gpui_component::button::Button;
        use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
        let this = cx.entity().downgrade();
        let mut zones: Vec<String> = all.iter().map(|g| g.zone.clone()).collect();
        zones.sort();
        zones.dedup();

        let zone = self.crawl_zone.clone();
        let w = this.clone();
        let zone_menu = Button::new("crawl-zone")
            .label(format!(
                "Dungeon: {}",
                zone.clone().unwrap_or_else(|| "all".to_string())
            ))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for z in std::iter::once(None).chain(zones.iter().cloned().map(Some)) {
                    let w = w.clone();
                    let label = z.clone().unwrap_or_else(|| "All dungeons".to_string());
                    let checked = zone == z;
                    menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                        move |_, _, cx| {
                            let z = z.clone();
                            let _ = w.update(cx, |v, cx| {
                                v.crawl_zone = z;
                                v.crawl_exported = None;
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });

        let sort = self.crawl_sort;
        let view = self.crawl_view;
        let label = sort_label(sort, view);
        let w = this;
        let sort_menu = Button::new("crawl-sort")
            .label(format!("Sort: {label}"))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for &(s, _) in CRAWL_SORTS {
                    let label = sort_label(s, view);
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(sort == s).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.crawl_sort = s;
                                v.crawl_exported = None;
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });

        let metric = self.crawl_metric;
        let w = cx.entity().downgrade();
        let metric_menu = Button::new("crawl-metric")
            .label(format!(
                "Show: {}",
                CRAWL_METRICS
                    .iter()
                    .find(|m| m.0 == metric)
                    .map_or("", |m| m.1)
            ))
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for &(m, label) in CRAWL_METRICS {
                    let w = w.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(metric == m).on_click(
                        move |_, _, cx| {
                            let _ = w.update(cx, |v, cx| {
                                v.crawl_metric = m;
                                v.crawl_exported = None;
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(zone_menu)
            .when(view == CrawlView::Levels, |d| d.child(metric_menu))
            .when(view != CrawlView::Levels, |d| d.child(sort_menu))
    }

    /// The By level grid: a row per dungeon and tier, a column per level
    /// range, each cell washed in the app's cyan by how near it comes to its column's best.
    fn render_level_grid(
        &self,
        rows: &[crate::crawl_export::GridRow],
        cx: &mut Context<Self>,
    ) -> Div {
        const NAME: f32 = 290.;
        const CELL: f32 = 58.;
        let band_head = LEVEL_BANDS.iter().map(|b| {
            div()
                .flex_1()
                .min_w(px(CELL))
                .flex()
                .justify_center()
                .child(*b)
        });
        let head = h_flex()
            .gap(px(3.))
            .px(px(4.))
            .text_xs()
            .text_color(hex(MUTED))
            .child(div().w(px(NAME)).flex_none().child("dungeon · level"))
            .children(band_head)
            .child(div().w(px(18.)).flex_none());
        let lines = rows.iter().enumerate().map(|(i, r)| {
            let starred = r.cells.iter().flatten().any(|c| c.best);
            let label = r.name.clone();
            let cells = r.cells.iter().enumerate().map(|(b, c)| {
                let cell = div()
                    .id(SharedString::from(format!("lvl-{i}-{b}")))
                    .flex_1()
                    .min_w(px(CELL))
                    .h(px(36.))
                    .rounded(px(4.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_sm();
                match c {
                    None => cell.bg(hex(PANEL_2)),
                    Some(c) => {
                        let tip = c.tip.clone();
                        let cell = cell.tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                        });
                        // Tight lines, so the figure and its time sit as
                        // one block in the middle of the pill.
                        let time = div()
                            .text_xs()
                            .line_height(px(13.))
                            .opacity(0.75)
                            .font_weight(FontWeight::NORMAL)
                            .child(c.time.clone());
                        let figure = |t: String| div().line_height(px(17.)).child(t);
                        if c.best {
                            cell.bg(hex(YOU))
                                .text_color(hex(BG))
                                .font_weight(FontWeight::BOLD)
                                .child(figure(format!("★ {}", c.text)))
                                .child(time)
                        } else {
                            cell.bg(wash(YOU, 0.10 + 0.45 * c.ratio))
                                .text_color(hex(TEXT))
                                .child(figure(c.text.clone()))
                                .child(time)
                        }
                    }
                }
            });
            h_flex()
                .gap(px(3.))
                .px(px(4.))
                .child(
                    h_flex()
                        .w(px(NAME))
                        .flex_none()
                        .gap_2()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .rounded(px(3.))
                                .bg(hex(RAISED))
                                .text_xs()
                                .text_color(hex(MUTED))
                                .child(r.tier.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .font_weight(FontWeight::MEDIUM)
                                .when(starred, |d| d.text_color(hex(ACCENT)))
                                .child(r.name.clone()),
                        ),
                )
                .children(cells)
                .child(
                    div()
                        .id(SharedString::from(format!("lvl-hide-{i}")))
                        .w(px(18.))
                        .flex_none()
                        .flex()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(hex(MUTED))
                        .hover(|st| st.text_color(hex(TEXT)))
                        .child("×")
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new("Hide this row").build(window, cx)
                        })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.crawl_hidden.insert(label.clone());
                            v.crawl_exported = None;
                            cx.notify();
                        })),
                )
        });
        v_flex().gap(px(3.)).child(head).children(lines)
    }

    fn render_crawls(&self, cx: &mut Context<Self>) -> Div {
        let mut panel = v_flex()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(hex(BORDER))
            .bg(hex(PANEL));
        let all: &[norrlog_api::CrawlGroup] = self
            .crawls
            .as_ref()
            .map(|c| c.groups.as_slice())
            .unwrap_or(&[]);
        let tier_ok = |d: u8| self.crawl_tier.is_none_or(|t| d == t);
        let zone_ok = |z: &str| self.crawl_zone.as_deref().is_none_or(|w| z == w);
        let mut groups: Vec<&norrlog_api::CrawlGroup> = all
            .iter()
            .filter(|g| tier_ok(g.difficulty) && zone_ok(&g.zone))
            .collect();
        // The report's order is most runs first.
        match self.crawl_sort {
            CrawlSort::Runs => {}
            CrawlSort::Motes => groups.sort_by(|a, b| b.avg_motes.total_cmp(&a.avg_motes)),
            CrawlSort::Fastest => groups.sort_by(|a, b| a.avg_minutes.total_cmp(&b.avg_minutes)),
            CrawlSort::PerHour => groups.sort_by(|a, b| per_hour(b).total_cmp(&per_hour(a))),
        }
        let mut runs: Vec<&norrlog_api::CrawlRun> = self
            .crawls
            .as_ref()
            .map(|c| c.every.iter().collect())
            .unwrap_or_default();
        runs.retain(|r| tier_ok(r.difficulty) && zone_ok(&r.zone));
        // The report's order is newest first.
        match self.crawl_sort {
            CrawlSort::Runs => {}
            CrawlSort::Motes => runs.sort_by_key(|a| std::cmp::Reverse(a.total_motes())),
            CrawlSort::Fastest => runs.sort_by(|a, b| run_minutes(a).total_cmp(&run_minutes(b))),
            CrawlSort::PerHour => runs.sort_by(|a, b| run_per_hour(b).total_cmp(&run_per_hour(a))),
        }
        let view = self.crawl_view;
        let head = {
            let runs: u32 = groups.iter().map(|g| g.runs).sum();
            if runs == 0 {
                String::new()
            } else {
                let motes: f64 = groups.iter().map(|g| g.avg_motes * f64::from(g.runs)).sum();
                let minutes: f64 = groups
                    .iter()
                    .map(|g| g.avg_minutes * f64::from(g.runs))
                    .sum();
                let motes = motes.round() as u64;
                format!(
                    "{} run{}, {} mote{}, {} motes and {} a run",
                    runs,
                    if runs == 1 { "" } else { "s" },
                    motes,
                    if motes == 1 { "" } else { "s" },
                    trim_avg(motes as f64 / f64::from(runs)),
                    run_time(minutes / f64::from(runs))
                )
            }
        };
        let metric = self.crawl_metric;
        let (grid, unknown) = if view == CrawlView::Levels {
            level_grid(&runs, metric)
        } else {
            (Vec::new(), 0)
        };
        let grid_shown: Vec<&LevelRow> = grid
            .iter()
            .filter(|r| !self.crawl_hidden.contains(&r.label))
            .collect();
        let grid_rows = grid_cells(&grid_shown, metric);
        let table: Option<(&'static [crate::crawl_export::Col], Vec<_>)> = match view {
            CrawlView::Levels => None,
            CrawlView::Dungeons => Some((
                crate::crawl_export::GROUPS,
                groups
                    .iter()
                    .map(|g| {
                        vec![
                            g.zone.clone(),
                            format!("D{}", g.difficulty),
                            g.runs.to_string(),
                            trim_avg(g.avg_motes),
                            format!("{}–{}", g.best, g.worst),
                            run_time(g.avg_minutes),
                            trim_avg(per_hour(g)),
                            tier_line(g),
                        ]
                    })
                    .collect(),
            )),
            CrawlView::Runs => Some((
                crate::crawl_export::RUNS,
                runs.iter()
                    .map(|r| {
                        vec![
                            r.zone.clone(),
                            format!("D{}", r.difficulty),
                            when(Some(r.completed)),
                            r.level.map_or("?".into(), |l| l.to_string()),
                            r.total_motes().to_string(),
                            run_time(run_minutes(r)),
                            trim_avg(run_per_hour(r)),
                            run_tier_line(r),
                        ]
                    })
                    .collect(),
            )),
        };
        let sub = {
            let mut parts = vec![head.clone()];
            if view == CrawlView::Runs {
                parts.push("every run".into());
            }
            if view == CrawlView::Levels {
                parts.push(
                    CRAWL_METRICS
                        .iter()
                        .find(|m| m.0 == metric)
                        .map_or("", |m| m.1)
                        .to_lowercase(),
                );
            }
            if let Some(t) = self.crawl_tier {
                parts.push(format!("D{t} only"));
            }
            if let Some(z) = &self.crawl_zone {
                parts.push(z.clone());
            }
            let sort = self.crawl_sort;
            if sort != CrawlSort::Runs && view != CrawlView::Levels {
                parts.push(format!(
                    "sorted by {}",
                    sort_label(sort, view).to_lowercase()
                ));
            }
            parts.retain(|p| !p.is_empty());
            parts.join(" · ")
        };
        let view_tab = |id: &'static str, label: &'static str, v: CrawlView| {
            div()
                .id(id)
                .px_2()
                .rounded(px(5.))
                .cursor_pointer()
                .text_sm()
                .when(view == v, |d| d.bg(hex(PANEL_2)).text_color(hex(ACCENT)))
                .when(view != v, |d| {
                    d.text_color(hex(MUTED))
                        .hover(|st| st.text_color(hex(TEXT)))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.crawl_view = v;
                    this.crawl_exported = None;
                    cx.notify();
                }))
        };
        let (shown, make): (usize, CrawlPicture) = match table {
            Some((cols, rows)) => {
                let sub = sub.clone();
                (
                    rows.len(),
                    std::sync::Arc::new(move || {
                        crate::crawl_export::png("Dungeon crawls", &sub, cols, &rows)
                    }),
                )
            }
            None => {
                let (sub, rows) = (sub.clone(), grid_rows.clone());
                (
                    rows.len(),
                    std::sync::Arc::new(move || {
                        crate::crawl_export::grid_png(
                            "Dungeon crawls by level",
                            &sub,
                            &LEVEL_BANDS,
                            &rows,
                        )
                    }),
                )
            }
        };
        panel = panel.child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hex(MUTED))
                        .child("DUNGEON CRAWLS"),
                )
                .child(view_tab(
                    "crawl-view-dungeons",
                    "By dungeon",
                    CrawlView::Dungeons,
                ))
                .child(view_tab("crawl-view-levels", "By level", CrawlView::Levels))
                .child(view_tab("crawl-view-runs", "Every run", CrawlView::Runs))
                .child(div().text_sm().text_color(hex(MUTED)).child(head))
                .child(div().flex_1())
                .when(shown > 0, |d| {
                    d.children(self.render_crawl_export(make, cx))
                }),
        );
        if !all.is_empty() {
            panel = panel.child(self.render_crawl_filters(all, cx));
        }
        let cell = |w: f32, s: String| div().w(px(w)).flex_none().child(s);
        let num = |w: f32, s: String| div().w(px(w)).flex_none().flex().justify_end().child(s);
        let line = || {
            h_flex()
                .gap_3()
                .px(px(9.))
                .py(px(5.))
                .rounded(px(5.))
                .bg(hex(PANEL_2))
        };
        let zone_cell = |z: &str, dim: bool| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .font_weight(FontWeight::MEDIUM)
                .when(dim, |d| d.text_color(hex(MUTED)))
                .child(z.to_string())
        };
        let tiers_cell = |t: String| {
            div()
                .w(px(260.))
                .flex_none()
                .text_sm()
                .text_color(hex(MUTED))
                .child(t)
        };
        if shown == 0 {
            panel = panel.child(div().py_2().text_color(hex(MUTED)).child(
                if self.crawls.is_none() {
                    "Loading…"
                } else if all.is_empty() {
                    "No dungeon crawl completed yet"
                } else if view != CrawlView::Dungeons
                    && self.crawls.as_ref().is_some_and(|c| c.every.is_empty())
                {
                    "This daemon does not list single runs; restart it after updating"
                } else if view == CrawlView::Levels && !grid.is_empty() {
                    "Every row is hidden"
                } else if view == CrawlView::Levels && unknown > 0 {
                    "No run here has a level stated: a /who before the next crawl gives one"
                } else {
                    "No crawl matches these filters"
                },
            ));
        } else if view == CrawlView::Levels {
            panel = panel.child(self.render_level_grid(&grid_rows, cx));
        } else if view == CrawlView::Dungeons {
            panel = panel.child(
                h_flex()
                    .gap_3()
                    .px(px(9.))
                    .text_xs()
                    .text_color(hex(MUTED))
                    .child(div().flex_1().child("dungeon"))
                    .child(cell(44., "tier".into()))
                    .child(num(40., "runs".into()))
                    .child(num(64., "motes/run".into()))
                    .child(num(60., "best–low".into()))
                    .child(num(64., "avg time".into()))
                    .child(num(60., "motes/hr".into()))
                    .child(div().w(px(260.)).flex_none().child("per run, by tier")),
            );
            let mut last_zone: Option<&str> = None;
            for g in groups {
                let first = last_zone != Some(g.zone.as_str());
                last_zone = Some(g.zone.as_str());
                panel = panel.child(
                    line()
                        .child(zone_cell(&g.zone, !first))
                        .child(cell(44., format!("D{}", g.difficulty)))
                        .child(num(40., g.runs.to_string()))
                        .child(num(64., trim_avg(g.avg_motes)).font_weight(FontWeight::SEMIBOLD))
                        .child(num(60., format!("{}–{}", g.best, g.worst)))
                        .child(num(64., run_time(g.avg_minutes)))
                        .child(num(60., trim_avg(per_hour(g))))
                        .child(tiers_cell(tier_line(g))),
                );
            }
        } else {
            panel = panel.child(
                h_flex()
                    .gap_3()
                    .px(px(9.))
                    .text_xs()
                    .text_color(hex(MUTED))
                    .child(cell(120., "finished".into()))
                    .child(div().flex_1().child("dungeon"))
                    .child(cell(44., "tier".into()))
                    .child(num(40., "level".into()))
                    .child(num(50., "motes".into()))
                    .child(num(64., "time".into()))
                    .child(num(60., "motes/hr".into()))
                    .child(div().w(px(260.)).flex_none().child("by tier")),
            );
            for r in runs {
                panel = panel.child(
                    line()
                        .child(cell(120., when(Some(r.completed))).text_color(hex(MUTED)))
                        .child(zone_cell(&r.zone, false))
                        .child(cell(44., format!("D{}", r.difficulty)))
                        .child(num(40., r.level.map_or("?".into(), |l| l.to_string())))
                        .child(
                            num(50., r.total_motes().to_string()).font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(num(64., run_time(run_minutes(r))))
                        .child(num(60., trim_avg(run_per_hour(r))))
                        .child(tiers_cell(run_tier_line(r))),
                );
            }
        }
        if view == CrawlView::Levels {
            let hidden = grid.len() - grid_shown.len();
            let mut bits = Vec::new();
            if unknown > 0 {
                bits.push(format!(
                    "{unknown} run{} with no level stated left out",
                    if unknown == 1 { "" } else { "s" }
                ));
            }
            if !bits.is_empty() || hidden > 0 {
                panel = panel.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(hex(MUTED))
                        .children(bits)
                        .when(hidden > 0, |d| {
                            d.child(
                                div()
                                    .id("crawl-unhide")
                                    .cursor_pointer()
                                    .text_color(hex(LINK))
                                    .hover(|st| st.text_color(hex(LINK_HOVER)))
                                    .child(format!(
                                        "{hidden} row{} hidden · show all",
                                        if hidden == 1 { "" } else { "s" }
                                    ))
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.crawl_hidden.clear();
                                        v.crawl_exported = None;
                                        cx.notify();
                                    })),
                            )
                        }),
                );
            }
        }
        panel
    }

    fn trim_tasks(&mut self) {
        // Finished tasks are dropped as new ones start; a handful at most.
        if self._tasks.len() > 8 {
            self._tasks.drain(..self._tasks.len() - 8);
        }
    }

    /// A snapshot arrived: refresh what is showing, ten seconds apart.
    pub fn on_snapshot(
        &mut self,
        visible: bool,
        played_seconds: i64,
        sessions: u64,
        cx: &mut Context<Self>,
    ) {
        let changed = (played_seconds, sessions) != (self.played_seconds, self.sessions);
        self.played_seconds = played_seconds;
        self.sessions = sessions;
        if !visible || self.last_load.is_some_and(|t| t.elapsed() < REFRESH) {
            if changed && visible && self.sub == Sub::Motes {
                cx.notify();
            }
            return;
        }
        self.load_open(cx);
    }

    /// Fetch what the open subtab shows. Opening the tab calls this, so
    /// returning to Loot with This session showing refreshes that rather
    /// than All, which the renderer reloads whatever is open.
    pub fn load_open(&mut self, cx: &mut Context<Self>) {
        self.sub = match (self.only, self.sub) {
            (Some(only), _) => only,
            (None, Sub::Motes | Sub::Crawls) => Sub::All,
            (None, s) => s,
        };
        match self.sub {
            Sub::All => self.load_all(cx),
            Sub::Session => self.load_session(cx),
            Sub::Coin => self.load_coin(cx),
            Sub::Motes => {
                self.load_session(cx);
                self.load_all(cx);
            }
            Sub::Crawls => self.load_crawls(cx),
        }
    }

    fn select(&mut self, sub: Sub, cx: &mut Context<Self>) {
        self.sub = sub;
        match sub {
            Sub::Session => self.load_session(cx),
            Sub::Coin => self.load_coin(cx),
            Sub::Motes => {
                self.load_session(cx);
                self.load_all(cx);
            }
            Sub::Crawls => self.load_crawls(cx),
            Sub::All => {}
        }
        cx.notify();
    }

    /// The drill-down. A failed fetch leaves the list showing.
    fn open(&mut self, item: String, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self._tasks.push(cx.spawn(async move |this, cx| {
            let Ok(d) = api
                .get::<LootDetail>(format!("/api/loot/item?{}", query(&[("item", item)])))
                .await
            else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.detail = Some(d);
                cx.notify();
            });
        }));
        self.trim_tasks();
    }

    fn render_toolbar(&self, count: String, cx: &mut Context<Self>) -> Div {
        let sub = self.sub;
        let tab = |id: &'static str, label: &'static str, s: Sub| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded(px(5.))
                .cursor_pointer()
                .when(sub == s, |d| d.bg(hex(PANEL_2)).text_color(hex(ACCENT)))
                .when(sub != s, |d| {
                    d.text_color(hex(MUTED))
                        .hover(|st| st.text_color(hex(TEXT)))
                })
                .child(label)
                .on_click(cx.listener(move |v, _, _, cx| v.select(s, cx)))
        };
        if self.only == Some(Sub::Crawls) {
            return self.render_tier_tabs(count, cx);
        }
        if self.only.is_some() {
            return h_flex().gap_2().child(muted(count));
        }
        h_flex()
            .gap_2()
            .child(tab("loot-all", "All loot", Sub::All))
            .child(tab("loot-session", "This session", Sub::Session))
            .child(tab("loot-coin", "Coin", Sub::Coin))
            .when(sub == Sub::All, |d| {
                d.child(div().w(px(220.)).child(Input::new(&self.search).small()))
            })
            .child(muted(count))
    }

    fn row(&self, prefix: &str, i: &LootTally, cx: &mut Context<Self>) -> AnyElement {
        let name = i.item.clone();
        // Full width spelled out: a virtual list sizes its rows to their content.
        table::row(
            SharedString::from(format!("{prefix}-{}", i.item)),
            COLS,
            cells(i),
        )
        .w_full()
        .cursor_pointer()
        .on_click(cx.listener(move |v, _, _, cx| v.open(name.clone(), cx)))
        .into_any_element()
    }

    /// The All table draws only the rows in view: a long log has thousands
    /// of items, and drawing them all made every window refresh cost as much
    /// as the whole list.
    fn render_all(&self, cx: &mut Context<Self>) -> (String, Div) {
        let q = self.search.read(cx).value().trim().to_lowercase();
        let shown: Vec<usize> = (0..self.all.len())
            .filter(|&n| matches(&self.all[n], &q))
            .collect();
        // "seen", not "looted": an item left on the corpse is in the list too.
        let count = format!("{} of {} items seen", shown.len(), self.all.len());
        let card = v_flex()
            .rounded(px(8.))
            .border_1()
            .border_color(hex(BORDER))
            .bg(hex(PANEL))
            .overflow_hidden()
            .child(table::head(COLS));
        let card = if let Some(e) = &self.all_error {
            card.child(table::empty_row(e.clone()))
        } else if shown.is_empty() {
            card.child(table::empty_row("No matching items"))
        } else {
            let n = shown.len();
            let list = uniform_list(
                "loot-all",
                n,
                cx.processor(move |v: &mut Self, range: std::ops::Range<usize>, _, cx| {
                    // Only the All table carries item cards, as in the renderer.
                    range
                        .filter_map(|k| shown.get(k).and_then(|&n| v.all.get(n)).cloned())
                        .map(|i| v.row("la", &i, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .own_axis()
            .track_scroll(&self.all_scroll);
            // A virtual list draws no bar of its own.
            card.flex_1().min_h_0().child(
                div().relative().flex_1().min_h_0().child(list).child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(Scrollbar::vertical(&self.all_scroll).viewport_from_layout()),
                ),
            )
        };
        (count, card)
    }

    fn render_session(&self, cx: &mut Context<Self>) -> (String, Div) {
        let rows = motes_first(&self.session);
        let total: u64 = rows.iter().map(|i| i.count).sum();
        let sold: u64 = rows.iter().map(|i| i.sold_total_copper).sum();
        let count = if self.session_start != 0 {
            format!(
                "since {} — {total} items, {} kinds",
                when(Some(self.session_start)),
                rows.len()
            )
        } else {
            "no session yet".into()
        };
        let body: Vec<AnyElement> = if rows.is_empty() {
            vec![table::empty_row("Nothing seen dropping this session yet").into_any_element()]
        } else {
            rows.iter().map(|i| self.row("ls", i, cx)).collect()
        };
        let summary = format!(
            "{:.2}pp from corpses · {:.2}pp auto-sold",
            self.session_coin as f64 / 1000.,
            sold as f64 / 1000.
        );
        let panel = v_flex().gap_3().child(
            v_flex()
                .rounded(px(8.))
                .border_1()
                .border_color(hex(BORDER))
                .bg(hex(PANEL))
                .overflow_hidden()
                .child(div().px_3().py_2().text_color(hex(MUTED)).child(summary))
                .child(table::head(COLS))
                .children(body),
        );
        (count, panel)
    }

    /// Plat per hour this session, and the running total on file.
    fn render_coin(&self) -> (String, Div) {
        let Some(c) = &self.coin else {
            return ("reading…".into(), v_flex());
        };
        let s = &c.session;
        let a = &c.all_time;
        let count = match c.since {
            Some(t) => format!("on file since {}", when(Some(t))),
            None => "no coin on file yet".into(),
        };
        let split = |x: &norrlog_api::CoinSplit| {
            format!(
                "{} corpses · {} auto-sold · {} merchants · {} spent",
                plat(x.corpse),
                plat(x.autosold),
                plat(x.merchant),
                plat(x.spent)
            )
        };
        let rate = match c.per_hour {
            Some(r) => plat(r),
            None if c.session_start == 0 => "—".into(),
            None => "after 5 min".into(),
        };
        let tiles = h_flex()
            .gap_3()
            .flex_wrap()
            .child(stat(
                "This session",
                plat(s.income),
                Some(if c.session_start > 0 {
                    format!("since {}", when(Some(c.session_start)))
                } else {
                    "no session yet".into()
                }),
            ))
            .child(stat(
                "Per hour",
                rate,
                Some("this session's income over its length".into()),
            ))
            .child(stat(
                "Last hour",
                plat(c.last_hour),
                Some("by the log's clock".into()),
            ))
            .child(stat(
                "This log",
                if c.partial {
                    format!("≥ {}", plat(a.income))
                } else {
                    plat(a.income)
                },
                Some(if c.partial {
                    format!(
                        "at least: only the log's load window was read; {} spent",
                        plat(a.spent)
                    )
                } else {
                    format!("income; {} spent at merchants", plat(a.spent))
                }),
            ));
        let days = card("By day").children(if c.days.is_empty() {
            vec![hint("No coin yet.").into_any_element()]
        } else {
            let top = c.days.iter().map(|d| d.income).max().unwrap_or(1).max(1) as f32;
            c.days
                .iter()
                .map(|d| {
                    h_flex()
                        .gap_3()
                        .child(
                            div()
                                .w(px(96.))
                                .text_color(hex(MUTED))
                                .child(d.date.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(10.))
                                .rounded(px(3.))
                                .bg(hex(PANEL_2))
                                .child(
                                    div()
                                        .h_full()
                                        .rounded(px(3.))
                                        .bg(hex(GOLD))
                                        .w(relative(d.income as f32 / top)),
                                ),
                        )
                        .child(div().w(px(96.)).text_right().child(plat(d.income)))
                        .child(div().w(px(150.)).text_right().text_color(hex(MUTED)).child(
                            if d.spent > 0 {
                                format!("{} spent", plat(d.spent))
                            } else {
                                String::new()
                            },
                        ))
                        .into_any_element()
                })
                .collect()
        });
        let zones = card("Best zones, this log").children(if c.zones.is_empty() {
            vec![hint("No coin yet.").into_any_element()]
        } else {
            c.zones
                .iter()
                .map(|z| {
                    h_flex()
                        .justify_between()
                        .child(div().child(z.zone.clone()))
                        .child(div().text_color(hex(GOLD)).child(plat(z.income)))
                        .into_any_element()
                })
                .collect()
        });
        let body = v_flex()
            .gap_3()
            .child(tiles)
            .child(hint(format!("This session: {}", split(s))))
            .child(hint(format!("This log: {}", split(a))))
            .child(days)
            .child(zones)
            .child(hint(
                "Corpse coin includes a group's split. This log is the followed log as far as it has \
                 been read; other logs are not counted. Per hour is from the session's start, a gap of \
                 30 minutes or more in the log.",
            ));
        (count, body)
    }

    fn render_motes(&self, cx: &mut Context<Self>) -> (String, Div) {
        let motes = mote_ladder(&self.all);
        let this_session: std::collections::HashMap<String, u64> = self
            .session
            .iter()
            .filter(|i| is_mote(&i.item))
            .map(|i| (i.item.to_lowercase(), i.count))
            .collect();
        let summary = motes_summary(
            &motes,
            this_session.values().sum(),
            self.played_seconds,
            self.sessions,
        );
        let count = format!("{} mote tiers", motes.len());
        let max = motes.iter().map(|m| m.count).max().unwrap_or(1).max(1) as f32;
        let rows: Vec<AnyElement> = if motes.is_empty() {
            vec![
                div()
                    .py_2()
                    .text_color(hex(MUTED))
                    .child("No motes looted yet")
                    .into_any_element(),
            ]
        } else {
            motes
                .iter()
                .map(|m| {
                    let n = this_session
                        .get(&m.item.to_lowercase())
                        .copied()
                        .unwrap_or(0);
                    let name = m.item.clone();
                    let row = h_flex()
                        .id(SharedString::from(format!("mote-{}", m.item)))
                        .relative()
                        .justify_between()
                        .gap_3()
                        .px(px(9.))
                        .py(px(5.))
                        .rounded(px(5.))
                        .bg(hex(PANEL_2))
                        .overflow_hidden()
                        .cursor_pointer()
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left_0()
                                .w(relative(m.count as f32 / max))
                                .bg(wash(YOU, 0.22)),
                        )
                        .child(div().font_weight(FontWeight::MEDIUM).child(m.item.clone()))
                        .child(
                            h_flex()
                                .gap(px(19.))
                                .flex_none()
                                .child(muted(format!(
                                    "{} source{}",
                                    m.sources.len(),
                                    if m.sources.len() == 1 { "" } else { "s" }
                                )))
                                .child(if n > 0 {
                                    div()
                                        .min_w(px(70.))
                                        .flex()
                                        .justify_end()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("+{n}"))
                                } else {
                                    div()
                                        .min_w(px(70.))
                                        .flex()
                                        .justify_end()
                                        .text_color(hex(MUTED))
                                        .child("—")
                                })
                                .child(
                                    div()
                                        .min_w(px(50.))
                                        .flex()
                                        .justify_end()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(m.count.to_string()),
                                ),
                        )
                        .on_click(cx.listener(move |v, _, _, cx| v.open(name.clone(), cx)));
                    row.into_any_element()
                })
                .collect()
        };
        let panel = v_flex()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(hex(BORDER))
            .bg(hex(PANEL))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(MUTED))
                            .child("MOTES OF POTENTIAL"),
                    )
                    .child(div().text_sm().text_color(hex(MUTED)).child(summary)),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap(px(19.))
                    .pr(px(9.))
                    .text_xs()
                    .text_color(hex(MUTED))
                    .child(
                        div()
                            .min_w(px(70.))
                            .flex()
                            .justify_end()
                            .child("this session"),
                    )
                    .child(div().min_w(px(50.)).flex().justify_end().child("this log")),
            )
            .child(v_flex().gap_1().children(rows));
        (count, panel)
    }

    fn render_detail(&self, d: &LootDetail, cx: &mut Context<Self>) -> Div {
        let back = div()
            .id("loot-back")
            .px_2()
            .py_1()
            .rounded(px(5.))
            .cursor_pointer()
            .hover(|s| s.bg(hex(PANEL_2)))
            .child("← Back to loot")
            .on_click(cx.listener(|v, _, _, cx| {
                v.detail = None;
                cx.notify();
            }));
        let span = if d.first_seen == d.last_seen {
            when(Some(d.first_seen))
        } else {
            format!("{} — {}", when(Some(d.first_seen)), when(Some(d.last_seen)))
        };
        let stacks = d
            .stacks
            .iter()
            .map(|(size, n)| format!("{size}×{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        let creatures = d.sources.len();
        let sources: Vec<AnyElement> = d
            .sources
            .iter()
            .enumerate()
            .map(|(k, s)| {
                table::row(
                    SharedString::from(format!("lds-{k}")),
                    SOURCE_COLS,
                    vec![
                        v_flex()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(s.mob.clone())
                                    .when_some(tier_label(&s.mode, s.difficulty), |d, t| {
                                        d.child(table::tag(t, ACCENT))
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hex(MUTED))
                                    .whitespace_normal()
                                    .child(s.zones.join(", ")),
                            )
                            .into_any_element(),
                        // What you left stays apart from what you took: same
                        // evidence about the creature, a different fact about you.
                        h_flex()
                            .gap_1()
                            .child(s.drops.to_string())
                            .when(s.left > 0, |d| d.child(muted(format!("+{} left", s.left))))
                            .into_any_element(),
                        muted(if s.quantity != s.drops {
                            s.quantity.to_string()
                        } else {
                            String::new()
                        })
                        .into_any_element(),
                        muted(if s.kills > 0 {
                            s.kills.to_string()
                        } else {
                            "—".into()
                        })
                        .into_any_element(),
                        match s.rate {
                            // Sightings per kill, not a percentage: two of an
                            // item on one corpse is two lines, and 2.00 is
                            // what happened.
                            Some(r) => div().child(format!("{r:.2}")).into_any_element(),
                            None => muted("no kills seen").into_any_element(),
                        },
                    ],
                )
                .into_any_element()
            })
            .collect();
        let zones: Vec<AnyElement> = if d.zones.is_empty() {
            vec![table::empty_row("No zone recorded").into_any_element()]
        } else {
            d.zones
                .iter()
                .enumerate()
                .map(|(k, (z, n))| {
                    table::row(
                        SharedString::from(format!("ldz-{k}")),
                        ZONE_COLS,
                        vec![
                            div().child(z.clone()).into_any_element(),
                            div().child(n.to_string()).into_any_element(),
                        ],
                    )
                    .into_any_element()
                })
                .collect()
        };
        v_flex()
            .gap_3()
            .child(h_flex().child(back))
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(d.item.clone()))
                    .child(muted(format!("{} · {span}", seen_line(d)))),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_3()
                    .child(stat("Seen", (d.drops + d.left).to_string(), Some(format!("{} taken, {} left", d.drops, d.left))))
                    .child(stat("Received", d.total.to_string(), Some(if d.total == 1 { "item".into() } else { "items".into() })))
                    .child(stat(
                        "Dropped by",
                        creatures.to_string(),
                        Some(if creatures == 1 { "creature".into() } else { "creatures".into() }),
                    ))
                    .child(stat("Zones", d.zones.len().to_string(), None))
                    .child(stat("Stack sizes", if stacks.is_empty() { "—".into() } else { stacks }, None)),
            )
            .child(
                card("Dropped by").child(table_card(SOURCE_COLS, sources)).child(hint(
                    "Per kill is every time the creature was seen dropping it — taken and left — divided by deaths of \
                     that creature in your own fights. It is not a percentage and can exceed 1: the client writes one \
                     line per slot on the corpse, so 2.00 means two per kill, which is what happened. It counts corpses \
                     you were there for, not the game's loot table, and a corpse you never opened still counts as a \
                     kill, so it runs low rather than wrong. A creature with no recorded kill shows nothing.",
                )),
            )
            .child(card("Where and what it was worth").child(table_card(ZONE_COLS, zones)).child(hint(worth(d))))
    }
}

impl Render for LootView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = if let Some(d) = self.detail.clone() {
            self.render_detail(&d, cx).into_any_element()
        } else {
            let (count, body) = match self.sub {
                Sub::All => {
                    // Scrolls inside its table, so the toolbar stays put.
                    let (count, body) = self.render_all(cx);
                    return v_flex()
                        .size_full()
                        .gap_3()
                        .child(self.render_toolbar(count, cx))
                        .child(body)
                        .into_any_element();
                }
                Sub::Session => self.render_session(cx),
                Sub::Coin => self.render_coin(),
                Sub::Motes => self.render_motes(cx),
                Sub::Crawls => self.render_crawl_page(cx),
            };
            v_flex()
                .gap_3()
                .child(self.render_toolbar(count, cx))
                .child(body)
                .into_any_element()
        };
        // Its own scroller: the shell draws this view cached at a fixed size.
        // The detail scrolls apart from the list, so going back keeps the
        // list where it was.
        let id = if self.detail.is_some() {
            "loot-detail-scroll"
        } else {
            "loot-scroll"
        };
        div()
            .size_full()
            .overflow_y_scrollbar()
            .id(id)
            .child(page)
            .into_any_element()
    }
}

// ---------------------------------------------------------------------------
// The rules, apart from drawing.

/// The tier tabs: All, D0 to D4, and any other tier a run was done at.
fn crawl_tiers(runs: &[norrlog_api::CrawlRun]) -> Vec<Option<u8>> {
    let mut tiers: Vec<u8> = (0..=4).chain(runs.iter().map(|r| r.difficulty)).collect();
    tiers.sort_unstable();
    tiers.dedup();
    std::iter::once(None)
        .chain(tiers.into_iter().map(Some))
        .collect()
}

/// What a set of crawl runs adds up to.
#[derive(Debug, Default, PartialEq)]
struct CrawlTotals {
    runs: u32,
    dungeons: usize,
    motes: u64,
    minutes: f64,
    fastest: Option<f64>,
    /// The run with the most motes: its motes, dungeon, tier and when it
    /// completed. The newer wins a tie.
    best: Option<(u64, String, u8, i64)>,
    /// Motes by name, up the ladder, each tier's fragments after its motes.
    by_mote: Vec<(String, u64)>,
}

fn crawl_totals(runs: &[&norrlog_api::CrawlRun]) -> CrawlTotals {
    let mut t = CrawlTotals::default();
    let mut zones = std::collections::HashSet::new();
    let mut by_mote: std::collections::HashMap<&str, u64> = std::collections::HashMap::new();
    for r in runs {
        t.runs += 1;
        zones.insert(r.zone.as_str());
        let motes = r.total_motes();
        t.motes += motes;
        let m = run_minutes(r);
        t.minutes += m;
        t.fastest = Some(t.fastest.map_or(m, |f| f.min(m)));
        let better = t
            .best
            .as_ref()
            .is_none_or(|b| (motes, r.completed) > (b.0, b.3));
        if better {
            t.best = Some((motes, r.zone.clone(), r.difficulty, r.completed));
        }
        for (name, n) in &r.motes {
            *by_mote.entry(name.as_str()).or_default() += n;
        }
    }
    t.dungeons = zones.len();
    let mut by_mote: Vec<(String, u64)> = by_mote
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    by_mote.sort_by(|a, b| {
        mote_tier(&a.0)
            .cmp(&mote_tier(&b.0))
            .then_with(|| is_fragment(&a.0).cmp(&is_fragment(&b.0)))
            .then_with(|| a.0.cmp(&b.0))
    });
    t.by_mote = by_mote;
    t
}

/// The level ranges of the By level grid, five levels each up to the
/// cap, which has its own column.
const LEVEL_BANDS: [&str; 12] = [
    "1–4", "5–9", "10–14", "15–19", "20–24", "25–29", "30–34", "35–39", "40–44", "45–49", "50–54",
    "55",
];

/// The column a level falls in: anything from 55 up is at the cap.
fn level_band(level: u32) -> usize {
    if level >= 55 {
        11
    } else {
        (level / 5) as usize
    }
}

/// What a By level cell shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CrawlMetric {
    PerHour,
    PerRun,
    Runs,
    /// The newest run's motes.
    Last,
}

const CRAWL_METRICS: &[(CrawlMetric, &str)] = &[
    (CrawlMetric::PerHour, "Motes an hour"),
    (CrawlMetric::PerRun, "Motes a run"),
    (CrawlMetric::Runs, "Runs"),
    (CrawlMetric::Last, "Last run"),
];

/// The newest run of a cell, for the Last run figures.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LastRun {
    completed: i64,
    motes: u64,
    minutes: f64,
    kills: u32,
    xp_milli: u64,
    xp_unstated: u32,
    chest_xp: bool,
}

/// The runs of one dungeon and tier at one level range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct BandCell {
    runs: u32,
    motes: u64,
    minutes: f64,
    last: LastRun,
}

impl BandCell {
    fn value(&self, m: CrawlMetric) -> f64 {
        match m {
            CrawlMetric::Last => self.last.motes as f64,
            CrawlMetric::Runs => f64::from(self.runs),
            CrawlMetric::PerRun => self.motes as f64 / f64::from(self.runs.max(1)),
            CrawlMetric::PerHour if self.minutes > 0.0 => self.motes as f64 * 60.0 / self.minutes,
            CrawlMetric::PerHour => 0.0,
        }
    }
}

/// One row of the By level grid: a dungeon at one tier, as the client
/// names it ("Befallen 4 (Refined)"), with a cell per level range.
#[derive(Debug, PartialEq)]
struct LevelRow {
    label: String,
    difficulty: u8,
    cells: [Option<BandCell>; 12],
}

impl LevelRow {
    fn first_band(&self) -> usize {
        self.cells.iter().position(Option::is_some).unwrap_or(12)
    }
}

/// The runs by dungeon and tier against level range, in waterfall order:
/// by the lowest range a row was run at, the best of a range first. Runs
/// with no level stated are left out and counted.
fn level_grid(runs: &[&norrlog_api::CrawlRun], metric: CrawlMetric) -> (Vec<LevelRow>, usize) {
    let mut rows: Vec<LevelRow> = Vec::new();
    let mut unknown = 0;
    for r in runs {
        let Some(level) = r.level else {
            unknown += 1;
            continue;
        };
        let at = match rows
            .iter()
            .position(|x| x.label == r.label && x.difficulty == r.difficulty)
        {
            Some(i) => i,
            None => {
                rows.push(LevelRow {
                    label: r.label.clone(),
                    difficulty: r.difficulty,
                    cells: [None; 12],
                });
                rows.len() - 1
            }
        };
        let c = rows[at].cells[level_band(level)].get_or_insert_default();
        c.runs += 1;
        c.motes += r.total_motes();
        c.minutes += run_minutes(r);
        if r.completed >= c.last.completed {
            c.last = LastRun {
                completed: r.completed,
                motes: r.total_motes(),
                minutes: run_minutes(r),
                kills: r.kills,
                xp_milli: r.xp_milli,
                xp_unstated: r.xp_unstated,
                chest_xp: r.chest_xp,
            };
        }
    }
    rows.sort_by(|a, b| {
        let (fa, fb) = (a.first_band(), b.first_band());
        let v = |r: &LevelRow, f: usize| r.cells[f].map_or(0.0, |c| c.value(metric));
        fa.cmp(&fb)
            .then_with(|| v(b, fb).total_cmp(&v(a, fa)))
            .then_with(|| a.label.cmp(&b.label))
    });
    (rows, unknown)
}

/// The best value in each level range of the rows shown, for the star.
fn band_best(rows: &[&LevelRow], metric: CrawlMetric) -> [f64; 12] {
    let mut best = [0.0f64; 12];
    for r in rows {
        for (b, c) in best.iter_mut().zip(&r.cells) {
            if let Some(c) = c {
                *b = b.max(c.value(metric));
            }
        }
    }
    best
}

/// The grid's rows as drawn, in the app and in the picture: each cell's
/// number, its share of its column's best, the star, and a tooltip.
fn grid_cells(rows: &[&LevelRow], metric: CrawlMetric) -> Vec<crate::crawl_export::GridRow> {
    let best = band_best(rows, metric);
    rows.iter()
        .map(|r| crate::crawl_export::GridRow {
            name: r.label.clone(),
            tier: format!("D{}", r.difficulty),
            cells: r
                .cells
                .iter()
                .zip(best)
                .map(|(c, best)| {
                    c.map(|c| {
                        let v = c.value(metric);
                        crate::crawl_export::GridCell {
                            text: metric_text(v, metric),
                            ratio: if best > 0.0 { (v / best) as f32 } else { 0.0 },
                            best: best > 0.0 && v >= best,
                            // Last run shows that run's own time.
                            time: if metric == CrawlMetric::Last {
                                run_time(c.last.minutes)
                            } else {
                                run_time(c.minutes / f64::from(c.runs.max(1)))
                            },
                            tip: format!(
                                "{} run{} · {} motes · {} a run · {}/hr\nLast run {}: {} motes in {} · {} kill{} · {}{}",
                                c.runs,
                                if c.runs == 1 { "" } else { "s" },
                                c.motes,
                                run_time(c.minutes / f64::from(c.runs.max(1))),
                                trim_avg(c.value(CrawlMetric::PerHour)),
                                when_short(Some(c.last.completed)),
                                c.last.motes,
                                run_time(c.last.minutes),
                                c.last.kills,
                                if c.last.kills == 1 { "" } else { "s" },
                                xp_text(c.last.xp_milli, c.last.xp_unstated),
                                if c.last.chest_xp { " + chest" } else { "" },
                            ),
                        }
                    })
                })
                .collect(),
        })
        .collect()
}

/// How far back the motes table looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Since {
    All,
    Week,
    Today,
    Hours6,
    Hour,
}

const SINCES: &[(Since, &str)] = &[
    (Since::All, "All"),
    (Since::Week, "This week"),
    (Since::Today, "Today"),
    (Since::Hours6, "Last 6 hours"),
    (Since::Hour, "Last hour"),
];

impl Since {
    /// The earliest completion it keeps, in log time; `None` keeps all.
    /// The week is the game's, from its Tuesday reset; today is from
    /// midnight on the player's clock, which log time is.
    fn cutoff(self, r: Option<&norrlog_api::CrawlReport>) -> Option<i64> {
        let now = r.map_or(0, |r| r.now);
        let now = if now > 0 {
            now
        } else {
            chrono::Local::now().naive_local().and_utc().timestamp()
        };
        match self {
            Since::All => None,
            Since::Week => Some(
                r.map(|r| r.week_start)
                    .filter(|&w| w > 0)
                    .unwrap_or(now - 7 * 86_400),
            ),
            Since::Today => Some(now.div_euclid(86_400) * 86_400),
            Since::Hours6 => Some(now - 6 * 3600),
            Since::Hour => Some(now - 3600),
        }
    }

    /// "this week", "in the last hour": for an empty table.
    fn phrase(self) -> &'static str {
        match self {
            Since::All => "yet",
            Since::Week => "this week",
            Since::Today => "today",
            Since::Hours6 => "in the last 6 hours",
            Since::Hour => "in the last hour",
        }
    }
}

/// The motes table as a picture: the runs it covers, what they add up to,
/// and each mote with a bar against the largest. `picked` names the tier
/// and dungeon the tabs chose.
fn motes_picture(t: &CrawlTotals, since: Since, picked: &str) -> CrawlPicture {
    let card = motes_card(t, since, picked);
    std::sync::Arc::new(move || crate::bestiary_export::png(&card))
}

fn motes_card(t: &CrawlTotals, since: Since, picked: &str) -> crate::bestiary_export::Card {
    let n = f64::from(t.runs.max(1));
    let max = t.by_mote.iter().map(|m| m.1).max().unwrap_or(1).max(1) as f32;
    let span = SINCES.iter().find(|x| x.0 == since).map_or("All", |x| x.1);
    let span = if since == Since::All {
        "every run"
    } else {
        span
    };
    let s = |k: usize| if k == 1 { "" } else { "s" };
    crate::bestiary_export::Card {
        name: "Motes from dungeon crawls".into(),
        place: format!("{picked} · {span}"),
        stats: vec![
            (
                "Runs".into(),
                t.runs.to_string(),
                format!("{} dungeon{}", t.dungeons, s(t.dungeons)),
            ),
            (
                "Motes".into(),
                t.motes.to_string(),
                format!("{} a run", trim_avg(t.motes as f64 / n)),
            ),
            (
                "Average run".into(),
                run_time(t.minutes / n),
                t.fastest
                    .map_or(String::new(), |m| format!("fastest {}", run_time(m))),
            ),
            (
                "Motes an hour".into(),
                if t.minutes > 0.0 {
                    trim_avg(t.motes as f64 * 60.0 / t.minutes)
                } else {
                    "—".into()
                },
                format!("over {}", run_time(t.minutes)),
            ),
        ],
        drops: t
            .by_mote
            .iter()
            .map(|(name, total)| crate::bestiary_export::CardDrop {
                item: name.clone(),
                seen: format!("{total} in all"),
                rate: trim_avg(*total as f64 / n),
                ratio: *total as f32 / max,
            })
            .collect(),
        drops_title: "MOTES · A RUN · IN ALL".into(),
        drops_empty: "No motes from these runs".into(),
        footer: "Your own runs".into(),
        ..Default::default()
    }
}

/// The last run as a picture: where and when, its figures, its motes.
fn last_run_card(r: &norrlog_api::CrawlRun) -> crate::bestiary_export::Card {
    let band = r.level.map(|l| LEVEL_BANDS[level_band(l)]);
    let s = |n: u32| if n == 1 { "" } else { "s" };
    let max = r.motes.values().copied().max().unwrap_or(1).max(1) as f32;
    let mut motes: Vec<(&String, &u64)> = r.motes.iter().collect();
    motes.sort_by(|a, b| {
        mote_tier(a.0)
            .cmp(&mote_tier(b.0))
            .then_with(|| is_fragment(a.0).cmp(&is_fragment(b.0)))
            .then_with(|| a.0.cmp(b.0))
    });
    let xp = if r.xp_milli > 0 {
        format!("{:.3}%", r.xp_milli as f64 / 1000.0)
    } else {
        "—".into()
    };
    let xp_under = match (r.xp_gains, r.xp_unstated) {
        (0, _) => "none from kills".to_string(),
        (g, 0) => format!("from {g} gain{}", s(g)),
        (g, u) => format!("{g} gains, {u} with no %"),
    };
    crate::bestiary_export::Card {
        name: format!("{} · D{}", r.zone, r.difficulty),
        place: format!(
            "{}{} · {}",
            band.map_or(String::new(), |b| format!("Level {b} · ")),
            run_time(run_minutes(r)),
            when(Some(r.completed))
        ),
        stats: vec![
            (
                "Run time".into(),
                run_time(run_minutes(r)),
                format!("{} motes an hour", trim_avg(run_per_hour(r))),
            ),
            ("Experience".into(), xp, xp_under),
            (
                "Chest XP".into(),
                if r.chest_xp { "Yes" } else { "No" }.into(),
                if r.chest_xp {
                    "amount not in the log".into()
                } else {
                    String::new()
                },
            ),
            ("Motes".into(), r.total_motes().to_string(), String::new()),
            ("Kills".into(), r.kills.to_string(), kills_note(r)),
            (
                "Ability points".into(),
                r.ability_points.to_string(),
                String::new(),
            ),
            (
                "Coin".into(),
                plat(r.coin),
                crate::loot::sold_note(r).unwrap_or_default(),
            ),
            ("Items".into(), r.items.to_string(), "besides motes".into()),
        ],
        drops: motes
            .iter()
            .map(|(name, n)| crate::bestiary_export::CardDrop {
                item: (*name).clone(),
                seen: String::new(),
                rate: n.to_string(),
                ratio: **n as f32 / max,
            })
            .collect(),
        drops_title: "MOTES".into(),
        drops_empty: "No motes this run".into(),
        footer: "Your own run · last dungeon crawl".into(),
        ..Default::default()
    }
}

/// The newest run the tabs and filter leave, and everything it gave: its
/// place, level range and time, then its kills, experience, the chest's
/// experience, ability points, coin, items and motes by tier.
fn render_last_run(r: &norrlog_api::CrawlRun, buttons: Vec<AnyElement>) -> Div {
    let band = r.level.map(|l| LEVEL_BANDS[level_band(l)]);
    let head = format!(
        "{} · D{}{} · {} · {}",
        r.zone,
        r.difficulty,
        band.map_or(String::new(), |b| format!(" · level {b}")),
        run_time(run_minutes(r)),
        when(Some(r.completed)),
    );
    let s = |n: u32| if n == 1 { "" } else { "s" };
    let xp_note = if r.xp_gains == 0 {
        None
    } else {
        Some(format!("from {} gain{}", r.xp_gains, s(r.xp_gains)))
    };
    let tiers = run_tier_line(r);
    v_flex()
        .gap_2()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .child(
            h_flex()
                .gap_3()
                .justify_between()
                .flex_wrap()
                .text_xs()
                .text_color(hex(MUTED))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("LAST RUN"))
                .child(div().flex_1().child(head))
                .children(buttons),
        )
        .child(
            div()
                .grid()
                .grid_cols(4)
                .gap_3()
                .child(stat(
                    "Run time",
                    run_time(run_minutes(r)),
                    Some(format!("{} motes an hour", trim_avg(run_per_hour(r)))),
                ))
                .child(stat(
                    "Experience",
                    xp_text(r.xp_milli, r.xp_unstated),
                    xp_note,
                ))
                .child(stat(
                    "Chest experience",
                    if r.chest_xp { "Yes" } else { "No" },
                    Some(if r.chest_xp {
                        "the log gives no amount".into()
                    } else {
                        "none from the reward".into()
                    }),
                ))
                .child(stat(
                    "Motes",
                    r.total_motes().to_string(),
                    (!tiers.is_empty()).then_some(tiers),
                ))
                .child(stat("Kills", r.kills.to_string(), Some(kills_note(r))))
                .child(stat("Ability points", r.ability_points.to_string(), None))
                .child(stat("Coin", plat(r.coin), crate::loot::sold_note(r)))
                .child(stat(
                    "Items looted",
                    r.items.to_string(),
                    Some("besides motes".into()),
                )),
        )
}

/// Experience a run's kills stated, as a share of a level: "0.538% XP",
/// with the lines that gave no percentage counted after it.
pub(crate) fn xp_text(milli: u64, unstated: u32) -> String {
    let stated = (milli > 0).then(|| format!("{:.3}% XP", milli as f64 / 1000.0));
    let more = (unstated > 0).then(|| {
        format!(
            "{unstated} gain{} with no %",
            if unstated == 1 { "" } else { "s" }
        )
    });
    match (stated, more) {
        (Some(a), Some(b)) => format!("{a} + {b}"),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => "no XP".into(),
    }
}

/// A cell's number as shown: whole runs and motes, one decimal for rates.
fn metric_text(v: f64, m: CrawlMetric) -> String {
    match m {
        CrawlMetric::Runs | CrawlMetric::Last => format!("{v:.0}"),
        _ => format!("{v:.1}"),
    }
}

fn is_mote(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == "mote")
        || is_fragment(&lower) && lower.ends_with(" potential")
}

/// A Fragment of a mote ("Fragment of Major Potential"), from reward chests
/// and raid bosses.
fn is_fragment(name: &str) -> bool {
    name.trim().to_lowercase().starts_with("fragment of ")
}

/// "Infinitesimal" before "Infinite", which it contains.
const MOTE_TIERS: [&str; 10] = [
    "Infinitesimal",
    "Minor",
    "Lesser",
    "Potential",
    "Greater",
    "Major",
    "Superior",
    "Grand",
    "Infinite",
    "Ascendant",
];

/// Where a mote sits on the ladder. "Mote of Potential" carries no adjective
/// and sits between Lesser and Greater; an unknown tier sorts last, so a new
/// one shows rather than vanishing.
fn mote_tier(name: &str) -> usize {
    if let Some(i) = MOTE_TIERS
        .iter()
        .position(|t| *t != "Potential" && name.contains(t))
    {
        return i;
    }
    let plain = name.trim().to_lowercase();
    if plain == "mote of potential" || plain == "fragment of potential" {
        3
    } else {
        MOTE_TIERS.len()
    }
}

fn mote_ladder(all: &[LootTally]) -> Vec<&LootTally> {
    let mut m: Vec<&LootTally> = all.iter().filter(|i| is_mote(&i.item)).collect();
    // A tier's fragments after its motes.
    m.sort_by(|a, b| {
        mote_tier(&a.item)
            .cmp(&mote_tier(&b.item))
            .then_with(|| is_fragment(&a.item).cmp(&is_fragment(&b.item)))
            .then_with(|| a.item.cmp(&b.item))
    });
    m
}

/// A group's motes per run by tier, as "Major 10 · Major frag. 2".
fn tier_line(g: &norrlog_api::CrawlGroup) -> String {
    g.avg_by_tier
        .iter()
        .map(|(m, a)| format!("{} {}", tier_word(m), trim_avg(*a)))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A mote's tier as one word: "Major" for a Mote of Major Potential,
/// "Plain" for the Mote of Potential.
fn tier_word(name: &str) -> String {
    let (rest, frag) = match name.strip_prefix("Fragment of ") {
        Some(r) => (r, true),
        None => (name.strip_prefix("Mote of ").unwrap_or(""), false),
    };
    let word = match rest.strip_suffix("Potential").map(str::trim) {
        Some("") => "Plain",
        Some(w) => w,
        None => return name.to_string(),
    };
    if frag {
        format!("{word} frag.")
    } else {
        word.to_string()
    }
}

/// A run's length: "40m", "1h 33m".
pub(crate) fn run_time(minutes: f64) -> String {
    let m = minutes.round().max(0.0) as u64;
    if m < 60 {
        format!("{m}m")
    } else {
        format!("{}h {:02}m", m / 60, m % 60)
    }
}

/// An average to one place, without a trailing ".0".
fn trim_avg(a: f64) -> String {
    let s = format!("{a:.1}");
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}

/// Motes first, then the daemon's order, each half as it came.
fn motes_first(v: &[LootTally]) -> Vec<&LootTally> {
    v.iter()
        .filter(|i| is_mote(&i.item))
        .chain(v.iter().filter(|i| !is_mote(&i.item)))
        .collect()
}

fn motes_summary(motes: &[&LootTally], session: u64, played_seconds: i64, sessions: u64) -> String {
    if motes.is_empty() {
        return String::new();
    }
    let total: u64 = motes.iter().map(|m| m.count).sum();
    let hours = played_seconds as f64 / 3600.;
    let mut rate = String::new();
    if total > 0 && hours >= 0.05 {
        rate = format!(
            " · {:.1}/hour over {hours:.1}h played",
            total as f64 / hours
        );
        if sessions > 0 {
            rate.push_str(&format!(
                ", {:.1} per session across {sessions}",
                total as f64 / sessions as f64
            ));
        }
    }
    format!(
        " — {session} this session · {total} in this log, across {} tier{}{rate}",
        motes.len(),
        if motes.len() == 1 { "" } else { "s" }
    )
}

fn matches(i: &LootTally, q: &str) -> bool {
    q.is_empty()
        || i.item.to_lowercase().contains(q)
        || i.sources.iter().any(|s| s.to_lowercase().contains(q))
}

/// Up to `n` names, then `+N`.
fn first(v: &[String], n: usize) -> String {
    let mut s = v.iter().take(n).cloned().collect::<Vec<_>>().join(", ");
    if v.len() > n {
        s.push_str(&format!(" +{}", v.len() - n));
    }
    s
}

/// What became of an item, as badges: `kept`, `sold`, `stored`,
/// `transmuted`, each `×N` only when it was not every copy.
fn fates(i: &LootTally) -> Vec<(String, u32)> {
    [
        (i.kept, "kept", MUTED),
        (i.sold, "sold", GOLD),
        (i.stored, "stored", YOU),
        (i.transmuted, "transmuted", PET),
    ]
    .into_iter()
    .filter(|(n, _, _)| *n > 0)
    .map(|(n, label, c)| {
        (
            if n == i.count {
                label.to_string()
            } else {
                format!("{label} ×{n}")
            },
            c,
        )
    })
    .collect()
}

/// "left on corpse", with a count only beside something also taken.
fn left_badge(i: &LootTally) -> Option<String> {
    (i.left > 0).then(|| {
        if i.count > 0 {
            format!("left on corpse ×{}", i.left)
        } else {
            "left on corpse".into()
        }
    })
}

/// The headline for an item's page, written around what was seen rather than
/// what was kept: an item never picked up is an ordinary outcome in live
/// EverQuest, and "0 received over 0 drops" read as though the page had
/// loaded wrong. From the eqparser fork (fc4e21b).
fn seen_line(d: &LootDetail) -> String {
    let plural = |n: u64| if n == 1 { "" } else { "s" };
    if d.drops == 0 {
        return format!("never taken · left on {} corpse{}", d.left, plural(d.left));
    }
    let taken = format!(
        "{} received over {} pickup{}",
        d.total,
        d.drops,
        plural(d.drops)
    );
    if d.left > 0 {
        format!("{taken} · left {} more", d.left)
    } else {
        taken
    }
}

fn fate_cell(i: &LootTally) -> AnyElement {
    let mut d = h_flex().gap_1().min_w_0().overflow_hidden();
    for (label, c) in fates(i) {
        d = d.child(
            div()
                .flex_none()
                .px(px(5.))
                .rounded(px(4.))
                .text_xs()
                .bg(wash(c, 0.18))
                .text_color(hex(c))
                .child(label),
        );
    }
    // Not a fate the item met in your hands, but in live EverQuest (no
    // auto-sell) the commonest outcome. The quietest badge for that reason:
    // coloured loudly it would drown the fates that are actually notable.
    if let Some(label) = left_badge(i) {
        d = d.child(
            div()
                .flex_none()
                .px(px(5.))
                .rounded(px(4.))
                .text_xs()
                .border_1()
                .border_color(hex(BORDER))
                .text_color(hex(MUTED))
                .child(label),
        );
    }
    if !i.stored_in.is_empty() {
        d = d.child(muted(format!("in {}", first(&i.stored_in, 2))).whitespace_nowrap());
    }
    if !i.transmuted_into.is_empty() {
        d = d.child(muted(format!("→ {}", first(&i.transmuted_into, 2))).whitespace_nowrap());
    }
    d.into_any_element()
}

fn cells(i: &LootTally) -> Vec<AnyElement> {
    vec![
        div().child(i.item.clone()).into_any_element(),
        if i.count > 0 {
            div().child(i.count.to_string()).into_any_element()
        } else {
            muted("—").into_any_element()
        },
        muted(if i.left > 0 {
            i.left.to_string()
        } else {
            String::new()
        })
        .into_any_element(),
        muted(first(&i.sources, 3)).into_any_element(),
        fate_cell(i),
        muted(if i.sold_total_copper > 0 {
            format!("{:.2}", i.sold_total_copper as f64 / 1000.)
        } else {
            String::new()
        })
        .into_any_element(),
    ]
}

/// What goes under a run's kills: the rares among them and its deaths,
/// "2 rares · no deaths".
pub(crate) fn kills_note(r: &norrlog_api::CrawlRun) -> String {
    let deaths = if r.deaths == 0 {
        "no deaths".to_string()
    } else {
        format!("{} death{}", r.deaths, if r.deaths == 1 { "" } else { "s" })
    };
    match r.rare_kills {
        0 => deaths,
        1 => format!("1 rare · {deaths}"),
        n => format!("{n} rares · {deaths}"),
    }
}

/// Under a run's coin: the part auto-sold loot brought in, when any did.
pub(crate) fn sold_note(r: &norrlog_api::CrawlRun) -> Option<String> {
    (r.sold_coin > 0).then(|| format!("{} auto-sold", plat(r.sold_coin)))
}

/// Copper as platinum: whole and grouped from 100p up, where the
/// fraction is noise, and to two places below.
pub(crate) fn plat(copper: u64) -> String {
    let p = copper / 1000;
    if p < 100 {
        return format!("{:.2}p", copper as f64 / 1000.);
    }
    let digits = p.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out + "p"
}

fn pp(c: f64) -> String {
    format!("{:.2}p", c / 1000.)
}

fn worth(d: &LootDetail) -> String {
    let mut w = Vec::new();
    if d.sales > 0 {
        w.push(format!(
            "sold {} time{} for {} (best {}, avg {})",
            d.sales,
            if d.sales == 1 { "" } else { "s" },
            pp(d.sold_total_copper as f64),
            pp(d.best_sale_copper as f64),
            pp(d.sold_total_copper as f64 / d.sales as f64)
        ));
    }
    if w.is_empty() {
        "Never sold, so there is no price on record.".into()
    } else {
        w.join(" · ")
    }
}

// ---------------------------------------------------------------------------
// Pieces.

fn table_card(cols: &[Col], rows: Vec<AnyElement>) -> Div {
    v_flex()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .overflow_hidden()
        .child(table::head(cols))
        .children(rows)
}

/// An instance's mode and tier as words, "Solo, Refined"; `None` for the
/// open world, or for a mode nobody recorded.
pub(crate) fn tier_label(mode: &str, difficulty: u8) -> Option<String> {
    let mode = match mode {
        "solo" => Some("Solo"),
        "group" => Some("Group"),
        "instance" => Some("Instance"),
        _ => None,
    };
    let tier = norrlog_api::TIER_NAMES
        .iter()
        .find(|t| t.0 == difficulty)
        .map(|t| t.1.to_string())
        .or_else(|| (difficulty > 0).then(|| format!("tier {difficulty}")));
    match (mode, tier) {
        (None, None) => None,
        (Some(m), None) => Some(m.to_string()),
        (None, Some(t)) => Some(t),
        (Some(m), Some(t)) => Some(format!("{m}, {t}")),
    }
}

/// A stat card: label, big value, optional small line under it.
pub(crate) fn stat(label: &str, value: impl Into<SharedString>, note: Option<String>) -> Div {
    v_flex()
        .gap_1()
        .p_3()
        .min_w(px(180.))
        .flex_1()
        .rounded(px(8.))
        .border_1()
        .border_color(hex(BORDER))
        .bg(hex(PANEL))
        .child(
            div()
                .text_xs()
                .text_color(hex(MUTED))
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(value.into()),
        )
        .when_some(note, |c, n| {
            c.child(div().text_xs().text_color(hex(MUTED)).child(n))
        })
}

#[cfg(test)]
mod tests {
    use super::{
        CrawlMetric, band_best, crawl_tiers, crawl_totals, fates, first, is_mote, kills_note,
        left_badge, level_band, level_grid, matches, mote_ladder, mote_tier, motes_first,
        motes_summary, plat, run_time, seen_line, tier_word, trim_avg, worth, xp_text,
    };
    use norrlog_api::{LootDetail, LootTally};

    /// Under a run's kills: the rares, when any, then the deaths.
    #[test]
    fn kills_note_names_the_rares_then_the_deaths() {
        let mut r = norrlog_api::CrawlRun::default();
        assert_eq!(kills_note(&r), "no deaths");
        r.rare_kills = 1;
        r.deaths = 2;
        assert_eq!(kills_note(&r), "1 rare · 2 deaths");
        r.rare_kills = 3;
        r.deaths = 0;
        assert_eq!(kills_note(&r), "3 rares · no deaths");
    }

    #[test]
    fn plat_groups_large_amounts_and_keeps_cents_on_small() {
        assert_eq!(plat(1_234), "1.23p");
        assert_eq!(plat(99_990), "99.99p");
        assert_eq!(plat(100_000), "100p");
        assert_eq!(plat(14_459_266), "14,459p");
        assert_eq!(plat(730_855_436), "730,855p");
    }

    fn t(item: &str, count: u64) -> LootTally {
        LootTally {
            item: item.into(),
            count,
            left: 0,
            sources: vec![],
            last_seen: 0,
            sold_total_copper: 0,
            kept: 0,
            sold: 0,
            stored: 0,
            transmuted: 0,
            stored_in: vec![],
            transmuted_into: vec![],
        }
    }

    #[test]
    fn a_mote_is_the_word_not_the_letters() {
        assert!(is_mote("Mote of Greater Potential"));
        assert!(is_mote("Fragment of Major Potential"));
        assert!(!is_mote("Pearlescent Fragment"));
        assert!(!is_mote("Fragment of the Void"));
        assert!(is_mote("mote"));
        assert!(!is_mote("Remote Control"));
        assert!(
            !is_mote("Motes"),
            "the renderer's \\bmote\\b does not match a plural either"
        );
    }

    #[test]
    fn the_ladder_reads_in_tier_order_with_unknown_tiers_last() {
        let all = [
            t("Mote of Major Potential", 1),
            t("Mote of Potential", 5),
            t("Mote of Odd Potential", 2),
            t("Mote of Infinitesimal Potential", 9),
            t("Bone Chips", 50),
            t("Mote of Lesser Potential", 3),
        ];
        let names: Vec<&str> = mote_ladder(&all).iter().map(|m| m.item.as_str()).collect();
        assert_eq!(
            names,
            [
                "Mote of Infinitesimal Potential",
                "Mote of Lesser Potential",
                "Mote of Potential",
                "Mote of Major Potential",
                "Mote of Odd Potential"
            ]
        );
        assert_eq!(mote_tier("Mote of Potential"), 3);
        assert_eq!(mote_tier("Fragment of Potential"), 3);
        assert!(mote_tier("Mote of Infinite Potential") > mote_tier("Mote of Grand Potential"));
        assert_eq!(mote_tier("Mote of Infinitesimal Potential"), 0);
    }

    #[test]
    fn a_session_lists_motes_first_and_otherwise_keeps_the_daemons_order() {
        let v = [
            t("Bone Chips", 9),
            t("Mote of Minor Potential", 1),
            t("Rat Ear", 2),
        ];
        let names: Vec<&str> = motes_first(&v).iter().map(|m| m.item.as_str()).collect();
        assert_eq!(names, ["Mote of Minor Potential", "Bone Chips", "Rat Ear"]);
    }

    #[test]
    fn fates_count_only_what_was_not_every_copy() {
        let mut i = t("Bone Chips", 548);
        i.kept = 9;
        i.stored = 539;
        let labels: Vec<String> = fates(&i).into_iter().map(|f| f.0).collect();
        assert_eq!(labels, ["kept ×9", "stored ×539"]);
        let mut j = t("Rusty Battle Axe +1", 5);
        j.sold = 5;
        assert_eq!(fates(&j)[0].0, "sold");
    }

    /// Left behind is a badge of its own, counted only beside something
    /// taken; a page for an item never taken says so instead of "0 over 0".
    #[test]
    fn what_was_left_reads_as_seen_not_as_nothing() {
        let mut never = t("Tiny Glowing Skull", 0);
        never.left = 2;
        assert_eq!(left_badge(&never).as_deref(), Some("left on corpse"));
        let mut both = t("Loose Scale", 3);
        both.left = 1;
        assert_eq!(left_badge(&both).as_deref(), Some("left on corpse ×1"));
        assert_eq!(left_badge(&t("Bone Chips", 4)), None);

        let mut d = norrlog_api::LootDetail {
            item: "Tiny Glowing Skull".into(),
            total: 0,
            drops: 0,
            left: 2,
            first_seen: 0,
            last_seen: 0,
            sources: vec![],
            zones: vec![],
            kept: 0,
            sold: 0,
            stored: 0,
            transmuted: 0,
            sold_total_copper: 0,
            sales: 0,
            best_sale_copper: 0,
            stacks: vec![],
        };
        assert_eq!(seen_line(&d), "never taken · left on 2 corpses");
        (d.total, d.drops, d.left) = (3, 1, 1);
        assert_eq!(seen_line(&d), "3 received over 1 pickup · left 1 more");
    }

    #[test]
    fn lists_stop_at_n_and_say_how_many_more() {
        let v: Vec<String> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(first(&v, 3), "a, b, c +2");
        assert_eq!(first(&v[..2], 3), "a, b");
    }

    #[test]
    fn search_matches_the_item_or_any_source() {
        let mut i = t("Bone Chips", 1);
        i.sources = vec!["a decaying skeleton".into()];
        assert!(matches(&i, "bone"));
        assert!(matches(&i, "decaying"));
        assert!(!matches(&i, "rat"));
        assert!(matches(&i, ""));
    }

    #[test]
    fn the_mote_summary_gives_a_rate_only_over_real_play() {
        let m = [t("Mote of Potential", 10), t("Mote of Minor Potential", 2)];
        let refs: Vec<&LootTally> = m.iter().collect();
        assert_eq!(
            motes_summary(&refs, 3, 7200, 4),
            " — 3 this session · 12 in this log, across 2 tiers · 6.0/hour over 2.0h played, 3.0 per session across 4"
        );
        assert_eq!(
            motes_summary(&refs, 0, 60, 1),
            " — 0 this session · 12 in this log, across 2 tiers"
        );
        assert_eq!(motes_summary(&[], 0, 7200, 1), "");
    }

    #[test]
    fn worth_names_sales_and_the_merchant_or_says_there_is_none() {
        let mut d = LootDetail {
            item: "x".into(),
            total: 1,
            drops: 1,
            left: 0,
            first_seen: 0,
            last_seen: 0,
            sources: vec![],
            zones: vec![],
            kept: 0,
            sold: 0,
            stored: 0,
            transmuted: 0,
            sold_total_copper: 0,
            sales: 0,
            best_sale_copper: 0,
            stacks: vec![],
        };
        assert_eq!(worth(&d), "Never sold, so there is no price on record.");
        d.sales = 2;
        d.sold_total_copper = 3000;
        d.best_sale_copper = 2000;
        assert_eq!(worth(&d), "sold 2 times for 3.00p (best 2.00p, avg 1.50p)");
    }

    #[test]
    fn crawl_tiers_read_as_one_word_and_averages_drop_a_bare_zero() {
        assert_eq!(tier_word("Mote of Major Potential"), "Major");
        assert_eq!(tier_word("Mote of Potential"), "Plain");
        assert_eq!(tier_word("Odd Mote"), "Odd Mote");
        assert_eq!(tier_word("Fragment of Major Potential"), "Major frag.");
        assert_eq!(tier_word("Fragment of Potential"), "Plain frag.");
        assert_eq!(trim_avg(3.0), "3");
        assert_eq!(trim_avg(2.25), "2.2");
        assert_eq!(trim_avg(0.83), "0.8");
        assert_eq!(run_time(39.6), "40m");
        assert_eq!(run_time(93.2), "1h 33m");
        assert_eq!(run_time(120.0), "2h 00m");
    }

    fn run(
        zone: &str,
        d: u8,
        mins: i64,
        done: i64,
        motes: &[(&str, u64)],
    ) -> norrlog_api::CrawlRun {
        norrlog_api::CrawlRun {
            zone: zone.into(),
            label: zone.into(),
            difficulty: d,
            modifier: None,
            started: done - mins * 60,
            completed: done,
            level: None,
            motes: motes.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn crawl_tabs_are_all_then_d0_to_d4_and_any_other_tier() {
        assert_eq!(
            crawl_tiers(&[run("Guk", 6, 30, 100, &[])]),
            vec![None, Some(0), Some(1), Some(2), Some(3), Some(4), Some(6)]
        );
        assert_eq!(crawl_tiers(&[]).len(), 6);
    }

    #[test]
    fn crawl_totals_add_up_runs_motes_and_time() {
        let a = run(
            "Guk",
            4,
            30,
            1000,
            &[
                ("Mote of Major Potential", 10),
                ("Fragment of Major Potential", 2),
            ],
        );
        let b = run("Guk", 4, 50, 2000, &[("Mote of Minor Potential", 12)]);
        let c = run("Kedge Keep", 4, 40, 3000, &[("Mote of Major Potential", 4)]);
        let t = crawl_totals(&[&a, &b, &c]);
        assert_eq!((t.runs, t.dungeons, t.motes), (3, 2, 28));
        assert_eq!(t.minutes, 120.0);
        assert_eq!(t.fastest, Some(30.0));
        // 12 and 12: the newer wins.
        assert_eq!(t.best, Some((12, "Guk".into(), 4, 2000)));
        let names: Vec<&str> = t.by_mote.iter().map(|m| m.0.as_str()).collect();
        assert_eq!(
            names[1..],
            ["Mote of Major Potential", "Fragment of Major Potential"]
        );
        assert_eq!(t.by_mote[1].1, 14);
        assert_eq!(crawl_totals(&[]), super::CrawlTotals::default());
    }

    #[test]
    fn levels_fall_in_fives_with_the_cap_on_its_own() {
        assert_eq!(level_band(1), 0);
        assert_eq!(level_band(4), 0);
        assert_eq!(level_band(5), 1);
        assert_eq!(level_band(54), 10);
        assert_eq!(level_band(55), 11);
        assert_eq!(level_band(60), 11);
    }

    /// The motes table's time filter: the game week from the daemon's reset,
    /// today from midnight, and the hours back from the daemon's clock.
    #[test]
    fn the_motes_filter_looks_back_from_the_daemons_clock() {
        use super::Since;
        let now = 20_000 * 86_400 + 15 * 3600;
        let r = norrlog_api::CrawlReport {
            now,
            week_start: now - 3 * 86_400,
            ..Default::default()
        };
        assert_eq!(Since::All.cutoff(Some(&r)), None);
        assert_eq!(Since::Week.cutoff(Some(&r)), Some(now - 3 * 86_400));
        assert_eq!(Since::Today.cutoff(Some(&r)), Some(now - 15 * 3600));
        assert_eq!(Since::Hours6.cutoff(Some(&r)), Some(now - 6 * 3600));
        assert_eq!(Since::Hour.cutoff(Some(&r)), Some(now - 3600));
    }

    /// The last run and the motes table both draw as pictures.
    #[test]
    fn the_last_run_and_the_motes_draw_as_pictures() {
        let mut r = run(
            "Befallen",
            4,
            32,
            50_000,
            &[
                ("Mote of Major Potential", 3),
                ("Mote of Minor Potential", 9),
            ],
        );
        r.level = Some(28);
        r.kills = 87;
        r.xp_gains = 87;
        r.xp_milli = 432_294;
        r.chest_xp = true;
        r.coin = 218_020;
        let card = super::last_run_card(&r);
        assert_eq!(card.name, "Befallen · D4");
        assert!(card.place.starts_with("Level 25–29 · "));
        assert!(
            card.stats
                .iter()
                .any(|s| s.0 == "Experience" && s.1 == "432.294%")
        );
        assert_eq!(card.drops.len(), 2);
        let png = crate::bestiary_export::png(&card).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let t = crawl_totals(&[&r]);
        let m = super::motes_card(&t, super::Since::Today, "D4");
        assert_eq!(m.place, "D4 · Today");
        assert!(crate::bestiary_export::png(&m).is_ok());
    }

    /// Last run shows the newest run of a range, whatever order they came.
    #[test]
    fn the_last_run_of_a_range_is_the_newest() {
        let at = |done: i64, motes: u64, kills: u32, xp: u64| {
            let mut r = run("Guk 4", 4, 30, done, &[("Mote of Minor Potential", motes)]);
            r.level = Some(22);
            r.kills = kills;
            r.xp_milli = xp;
            r
        };
        let runs = [at(9_000, 40, 50, 1_200), at(5_000, 10, 20, 300)];
        let refs: Vec<&norrlog_api::CrawlRun> = runs.iter().collect();
        let (rows, _) = level_grid(&refs, CrawlMetric::Last);
        let c = rows[0].cells[4].unwrap();
        assert_eq!((c.last.completed, c.last.kills), (9_000, 50));
        assert_eq!(c.value(CrawlMetric::Last), 40.0);
        assert_eq!(xp_text(1_200, 0), "1.200% XP");
        assert_eq!(xp_text(538, 2), "0.538% XP + 2 gains with no %");
        assert_eq!(xp_text(0, 0), "no XP");
    }

    #[test]
    fn the_level_grid_is_a_waterfall_with_the_best_of_each_range() {
        let at = |zone: &str, level: u32, mins: i64, motes: u64| {
            let mut r = run(zone, 4, mins, 10_000, &[("Mote of Minor Potential", motes)]);
            r.level = Some(level);
            r
        };
        let runs = [
            at("Guk 4", 22, 60, 30),
            at("Guk 4", 23, 30, 30),
            at("Sebilis 4", 3, 60, 10),
            at("Befallen 4", 12, 60, 50),
            at("Expedition 4", 2, 60, 40),
            run("Hole 4", 4, 30, 100, &[]),
        ];
        let refs: Vec<&norrlog_api::CrawlRun> = runs.iter().collect();
        let (rows, unknown) = level_grid(&refs, CrawlMetric::PerHour);
        assert_eq!(unknown, 1);
        let order: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        // Lowest range first; within 1–4 the better rate first.
        assert_eq!(order, ["Expedition 4", "Sebilis 4", "Befallen 4", "Guk 4"]);
        let guk = rows[3].cells[4].unwrap();
        assert_eq!((guk.runs, guk.motes, guk.minutes), (2, 60, 90.0));
        assert_eq!(guk.value(CrawlMetric::PerHour), 40.0);
        assert_eq!(guk.value(CrawlMetric::PerRun), 30.0);
        let shown: Vec<&super::LevelRow> = rows.iter().collect();
        let best = band_best(&shown, CrawlMetric::PerHour);
        assert_eq!(
            (best[0], best[2], best[4], best[11]),
            (40.0, 50.0, 40.0, 0.0)
        );
    }
}
