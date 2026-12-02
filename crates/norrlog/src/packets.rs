//! Packets: what the daemon reads from the game's traffic (`/api/collect`).
//!
//! Only shown when the daemon was built with collection (the hello's
//! `collect`). Polled every two seconds while the tab is open; the two
//! switches are `PUT /api/collect/settings`. A failed poll keeps the last
//! state on screen.

use crate::api::Api;
use crate::format::grouped;
use crate::item_tip::ItemCards;
use crate::parts::{card, card_suffixed, dim, empty, hint, stat};
use crate::table::tag;
use crate::theme::px;
use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{h_flex, v_flex};
use norrlog_api::{CollectSeen, CollectState, SpriteIcon};
use std::sync::Arc;
use std::time::Duration;

const POLL: Duration = Duration::from_secs(2);
/// Rows drawn per list; the daemon keeps a few hundred.
const ROWS: usize = 60;

pub struct PacketsView {
    api: Option<Api>,
    state: Option<CollectState>,
    /// Why the last ask failed, shown only while there is no state.
    error: Option<String>,
    /// The lists show only what no site has yet, or everything read.
    only_new: bool,
    visible: bool,
    poll: Option<Task<()>>,
    put: Option<Task<()>>,
    /// Icon sheets, fetched through the daemon from the followed game's
    /// site, which is the game the packets are filed under.
    cards: Entity<ItemCards>,
    _subs: Vec<Subscription>,
}

impl PacketsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let cards = cx.new(|_| ItemCards::new());
        let subs = vec![cx.observe(&cards, |_, _, cx| cx.notify())];
        PacketsView {
            cards,
            _subs: subs,
            api: None,
            state: None,
            error: None,
            only_new: true,
            visible: false,
            poll: None,
            put: None,
        }
    }

    pub fn set_api(&mut self, api: Option<Api>, cx: &mut Context<Self>) {
        self.cards.update(cx, |c, _| c.set_api(api.clone()));
        self.api = api;
        self.state = None;
        self.error = None;
        self.poll = None;
        if self.visible {
            self.start(cx);
        }
        cx.notify();
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let opened = visible && !self.visible;
        self.visible = visible;
        if opened {
            self.start(cx);
        } else if !visible {
            self.poll = None;
        }
    }

    /// Ask now and every [`POLL`] until the tab closes (dropping the task).
    fn start(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let got = api.get::<CollectState>("/api/collect".to_string()).await;
                let ok = this.update(cx, |v, cx| {
                    match got {
                        Ok(s) => {
                            v.state = Some(s);
                            v.error = None;
                        }
                        Err(e) => v.error = Some(e),
                    }
                    cx.notify();
                });
                if ok.is_err() {
                    return;
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    fn set(&mut self, save: Option<bool>, record: Option<bool>, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        // Shown at once; the answer, or the next poll, corrects it.
        if let Some(s) = self.state.as_mut() {
            s.save = save.unwrap_or(s.save);
            s.record = record.unwrap_or(s.record);
        }
        cx.notify();
        let body = serde_json::json!({ "save": save, "record": record });
        self.put = Some(cx.spawn(async move |this, cx| {
            let got = api
                .put_for::<CollectState>("/api/collect/settings".to_string(), body)
                .await;
            let _ = this.update(cx, |v, cx| {
                match got {
                    Ok(s) => v.state = Some(s),
                    Err(e) => {
                        if let Some(s) = v.state.as_mut() {
                            s.saving.error = Some(format!("Could not change it: {e}"));
                        }
                    }
                }
                cx.notify();
            });
        }));
    }
}

const SAVE_HINT: &str = "Kept in the collector's store until eqdb or eqldb takes it. \
    Only items, recipes, tasks, NPC locations and zones are kept; chat, the guild roster \
    and other players are never looked at.";

const RECORD_HINT: &str = "Writes the game's own traffic to a capture file, to read again \
    after a patch. Unlike the store, it holds guild chat and other players' names: it stays \
    on this machine.";

/// Seconds ago, in a few words.
fn ago(ts: f64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.);
    let s = (now - ts).max(0.) as i64;
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", s / 60),
        _ => format!("{}h ago", s / 3600),
    }
}

fn bytes(n: u64) -> String {
    match n {
        0..1_000_000 => format!("{:.0} kB", n as f64 / 1e3),
        _ => format!("{:.1} MB", n as f64 / 1e6),
    }
}

/// Where an item's icon is: the game's numbers start at 500, 36 to a
/// sheet, filling each 6×6 sheet down a column before moving right.
fn sprite(icon: u32) -> Option<SpriteIcon> {
    let i = icon.checked_sub(500)?;
    let at = (i % 36) as i32;
    Some(SpriteIcon {
        path: format!("/static/items/{:03}.png", i / 36 + 1),
        x: -(at / 6) * 40,
        y: -(at % 6) * 40,
        size: 40,
    })
}

/// One row: the icon, if any, beside the name and when, then its detail
/// and first few lines.
fn row(kind: &str, e: &CollectSeen, icon: Option<Arc<Image>>) -> Div {
    let lines = e
        .lines
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ");
    let body = v_flex()
        .flex_1()
        .min_w_0()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .gap_1()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_weight(FontWeight::MEDIUM)
                                .child(if e.name.is_empty() {
                                    format!("{kind} {}", e.id)
                                } else {
                                    e.name.clone()
                                }),
                        )
                        .when(e.new, |d| d.child(tag("new", GOLD).flex_none())),
                )
                .child(
                    dim(if e.times > 1 {
                        format!("{}× · {}", e.times, ago(e.last))
                    } else {
                        ago(e.last)
                    })
                    .text_sm()
                    .flex_none(),
                ),
        )
        .when(!e.detail.is_empty(), |d| {
            d.child(dim(e.detail.clone()).text_sm())
        })
        .when(!lines.is_empty(), |d| d.child(dim(lines).text_xs()));
    h_flex()
        .items_start()
        .gap_2()
        .px(px(9.))
        .py(px(5.))
        .rounded(px(5.))
        .bg(hex(PANEL_2))
        .when_some(icon, |d, i| {
            d.child(img(i).size(px(32.)).flex_none().rounded(px(3.)))
        })
        .child(body)
}

/// The list's total, and when it is longer than what is drawn, that only
/// the newest are: a big login reads thousands and draws sixty.
fn count_suffix(total: usize, shown: usize) -> String {
    if shown < total {
        format!("— newest {} of {}", shown, grouped(total as i64))
    } else {
        format!("— {}", grouped(total as i64))
    }
}

fn list(
    title: &str,
    kind: &str,
    rows: &[CollectSeen],
    more: Option<usize>,
    icons: &[Option<Arc<Image>>],
) -> Div {
    let suffix = more.map(|n| count_suffix(n, rows.len().min(ROWS)));
    card_suffixed(title, suffix).child(if rows.is_empty() {
        empty("Nothing yet")
    } else {
        v_flex().gap_1().children(
            rows.iter()
                .take(ROWS)
                .enumerate()
                .map(|(i, e)| row(kind, e, icons.get(i).cloned().flatten())),
        )
    })
}

impl Render for PacketsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(s) = self.state.clone() else {
            return div()
                .id("packets-scroll")
                .size_full()
                .child(empty(
                    self.error
                        .clone()
                        .map(|e| format!("The daemon did not answer: {e}"))
                        .unwrap_or_else(|| "Asking the daemon…".into()),
                ))
                .into_any_element();
        };
        let status = h_flex()
            .gap_2()
            .items_center()
            .child(if s.running {
                tag("reading", OK)
            } else {
                tag("not reading", MUTED)
            })
            .when_some(s.game.clone(), |d, g| {
                d.child(tag(if g == "eql" { "Legends" } else { "EverQuest" }, YOU))
            })
            .child(div().flex_1().min_w_0().child(s.why.clone()));
        let saving = {
            let sv = &s.saving;
            let pending: i64 = sv.totals.iter().map(|t| t.pending).sum();
            let records: i64 = sv.totals.iter().map(|t| t.records).sum();
            v_flex()
                .gap_1()
                .child(
                    Checkbox::new("collect-save")
                        .label("Keep what is read")
                        .checked(s.save)
                        .on_click(cx.listener(|v, on: &bool, _, cx| v.set(Some(*on), None, cx))),
                )
                .child(hint(SAVE_HINT))
                .when(s.save, |d| {
                    d.child(dim(format!(
                        "This session: {} new, {} changed. The store: {} records, {} not taken by a site yet.",
                        grouped(sv.new as i64),
                        grouped(sv.changed as i64),
                        grouped(records),
                        grouped(pending)
                    )).text_sm())
                })
                .when_some(sv.error.clone(), |d, e| {
                    d.child(div().text_sm().text_color(hex(GOLD)).child(e))
                })
        };
        let recording = {
            let r = &s.recording;
            v_flex()
                .gap_1()
                .child(
                    Checkbox::new("collect-record")
                        .label("Record the game's traffic")
                        .checked(s.record)
                        .on_click(cx.listener(|v, on: &bool, _, cx| v.set(None, Some(*on), cx))),
                )
                .child(hint(RECORD_HINT))
                .when_some(r.path.clone().filter(|_| s.record), |d, p| {
                    d.child(
                        dim(format!(
                            "{} datagrams from {} connections, {} — {p}",
                            grouped(r.datagrams as i64),
                            r.connections,
                            bytes(r.bytes)
                        ))
                        .text_sm(),
                    )
                })
                .when_some(r.error.clone(), |d, e| {
                    d.child(div().text_sm().text_color(hex(GOLD)).child(e))
                })
        };
        let traffic = format!(
            "{} datagrams · {} game connections ({} from their start) · {} checksum failures",
            grouped(s.datagrams as i64),
            s.game_connections,
            s.keyed_connections,
            grouped(s.crc_failures as i64)
        );
        let stats = h_flex()
            .gap_3()
            .flex_wrap()
            .child(stat(
                "Items",
                grouped(s.items as i64),
                Some(format!(
                    "{} new · {} sightings",
                    grouped(s.new_item_count as i64),
                    grouped(s.item_sightings as i64)
                )),
            ))
            .child(stat(
                "Recipes",
                grouped(s.recipes as i64),
                Some(format!("{} new", grouped(s.new_recipe_count as i64))),
            ))
            .child(stat(
                "Tasks",
                grouped(s.tasks as i64),
                Some(format!("{} new", grouped(s.new_task_count as i64))),
            ))
            .child(stat(
                "NPC locations",
                grouped(s.npcs as i64),
                Some(format!("in {} zones", s.npc_zones)),
            ));
        let pick = |id: &'static str, label: &'static str, on: bool, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .small()
                .when(on, |b| b.primary())
                .when(!on, |b| b.ghost())
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.only_new = id == "packets-new";
                    cx.notify();
                }))
        };
        let (items, recipes, tasks, counts) = if self.only_new {
            (
                &s.new_items,
                &s.new_recipes,
                &s.new_tasks,
                [s.new_item_count, s.new_recipe_count, s.new_task_count],
            )
        } else {
            (
                &s.recent_items,
                &s.recent_recipes,
                &s.recent_tasks,
                [s.items, s.recipes, s.tasks],
            )
        };
        // Asked for as drawn: a sheet is fetched the first time an item on
        // it shows, and only the drawn rows' sheets are.
        let icons: Vec<Option<Arc<Image>>> = items
            .iter()
            .take(ROWS)
            .map(|e| {
                let s = sprite(e.icon)?;
                self.cards.update(cx, |c, cx| c.sprite(&s, cx))
            })
            .collect();
        div()
            .id("packets-scroll")
            .size_full()
            .overflow_y_scrollbar()
            .child(
                v_flex()
                    .gap_3()
                    .child(
                        card("Collector")
                            .child(status)
                            .when(s.running || s.datagrams > 0, |d| {
                                d.child(dim(traffic).text_sm())
                            })
                            .child(
                                h_flex()
                                    .items_start()
                                    .gap_4()
                                    .child(saving.flex_1().min_w_0())
                                    .child(recording.flex_1().min_w_0()),
                            ),
                    )
                    .child(stats)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(pick("packets-new", "New for the sites", self.only_new, cx))
                            .child(pick(
                                "packets-all",
                                "Everything this session",
                                !self.only_new,
                                cx,
                            )),
                    )
                    .child(
                        h_flex()
                            .items_start()
                            .gap_3()
                            .child(
                                list("Items", "item", items, Some(counts[0]), &icons)
                                    .flex_1()
                                    .min_w_0(),
                            )
                            .child(
                                list("Recipes", "recipe", recipes, Some(counts[1]), &[])
                                    .flex_1()
                                    .min_w_0(),
                            )
                            .child(
                                list("Tasks", "task", tasks, Some(counts[2]), &[])
                                    .flex_1()
                                    .min_w_0(),
                            ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{count_suffix, sprite};

    /// Sheets fill down a column first: the 8th icon is one right, one down;
    /// the 37th starts the next sheet. Below 500 is no icon.
    #[test]
    fn a_long_list_says_it_shows_the_newest() {
        assert_eq!(count_suffix(0, 0), "— 0");
        assert_eq!(count_suffix(12, 12), "— 12");
        assert_eq!(count_suffix(1164, 60), "— newest 60 of 1,164");
    }

    #[test]
    fn icon_numbers_place_their_cell() {
        let at = |n| sprite(n).map(|s| (s.path, s.x, s.y));
        assert_eq!(at(499), None);
        assert_eq!(at(500), Some(("/static/items/001.png".into(), 0, 0)));
        assert_eq!(at(505), Some(("/static/items/001.png".into(), 0, -200)));
        assert_eq!(at(507), Some(("/static/items/001.png".into(), -40, -40)));
        assert_eq!(at(535), Some(("/static/items/001.png".into(), -200, -200)));
        assert_eq!(at(536), Some(("/static/items/002.png".into(), 0, 0)));
    }
}
