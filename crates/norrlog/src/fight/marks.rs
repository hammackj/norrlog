//! Marking actors from a meter row: the menu, and the class and pet tags.

use super::*;

/// What a mark menu asks for: what a name is and whose, or its class.
#[derive(Clone)]
pub(crate) enum MarkAsk {
    /// "player", "mercenary" or "pet", the owner, and a mercenary's job;
    /// a role of `None` takes the mark back.
    Role(Option<&'static str>, Option<String>, Option<String>),
    /// A class's full name; `None` takes it back.
    Class(Option<String>),
}

impl MarkAsk {
    /// The body `/api/actor-marks` or `/api/actor-classes` takes, and which.
    pub(crate) fn request(&self, name: &str) -> (&'static str, serde_json::Value) {
        match self {
            MarkAsk::Role(role, owner, merc_type) => (
                "/api/actor-marks",
                serde_json::json!({
                    "name": name, "role": role, "owner": owner, "merc_type": merc_type,
                }),
            ),
            MarkAsk::Class(class) => (
                "/api/actor-classes",
                serde_json::json!({ "name": name, "class": class }),
            ),
        }
    }
}

/// The daemon's words on the last mark that did not save, beside the name
/// it was for. The daemon applies a mark before saving it, so a failed save
/// still shows on the meter, and only this says it will be gone after a
/// restart. Kept through every refresh, since the reload shows the mark as
/// if it had been saved; replaced by the next mark's outcome, as a save that
/// works writes the earlier unsaved marks too.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MarkNote(Option<(String, String)>);

impl MarkNote {
    /// What a mark of `name` came back with.
    pub(crate) fn after(&mut self, name: &str, got: &Result<(), String>) {
        self.0 = got
            .as_ref()
            .err()
            .map(|why| (name.to_string(), why.clone()));
    }

    /// The warning as a line of its own.
    pub(crate) fn text(&self) -> Option<String> {
        self.0.as_ref().map(|(name, why)| format!("{name}: {why}"))
    }

    /// The warning, when it is about `name`.
    pub(crate) fn for_name(&self, name: &str) -> Option<&str> {
        self.0
            .as_ref()
            .filter(|(n, _)| n == name)
            .map(|(_, why)| why.as_str())
    }

    /// The warning drawn under the control it is about.
    pub(crate) fn line(text: impl Into<SharedString>) -> Div {
        div().text_sm().text_color(hex(ERR)).child(text.into())
    }
}

/// Who acts on a mark: the Encounters view refetches the fight, the
/// dashboard waits for the snapshot the daemon republishes.
pub(crate) type OnMark = std::rc::Rc<dyn Fn(String, MarkAsk, &mut App)>;

/// A meter row that can be marked, with what the menu needs to know about
/// it. You, your pets and creatures you fought cannot be.
#[derive(Clone)]
pub(crate) struct MarkTarget {
    name: String,
    role: Option<String>,
    owner: Option<String>,
    marked: bool,
    class: Option<String>,
    merc_type: Option<String>,
    /// The fight's players, as owners to offer.
    owners: Vec<String>,
}

impl MarkTarget {
    pub(crate) fn of(r: &MeterRow, meter: &[MeterRow]) -> Option<Self> {
        if r.is_you || r.is_pet || r.is_enemy {
            return None;
        }
        Some(Self {
            name: r.name.clone(),
            role: r.role.clone(),
            owner: r.pet_owner.clone(),
            marked: r.role_marked,
            class: r.class.clone(),
            merc_type: r.merc_type.clone(),
            owners: meter
                .iter()
                .filter(|o| o.name != r.name && !o.is_enemy && o.pet_kind.is_none() && !is_merc(o))
                .map(|o| o.name.clone())
                .collect(),
        })
    }

    /// The menu, the same from the "⋯" button and from a right click.
    pub(crate) fn menu(
        &self,
        mut menu: gpui_component::menu::PopupMenu,
        on: &OnMark,
        window: &mut Window,
        cx: &mut Context<gpui_component::menu::PopupMenu>,
    ) -> gpui_component::menu::PopupMenu {
        use gpui_component::menu::PopupMenuItem;
        let item =
            |menu: gpui_component::menu::PopupMenu, label: String, checked: bool, ask: MarkAsk| {
                let (on, name) = (on.clone(), self.name.clone());
                menu.item(
                    PopupMenuItem::new(label)
                        .checked(checked)
                        .on_click(move |_, _, cx| on(name.clone(), ask.clone(), cx)),
                )
            };
        let is = |k: &str, o: Option<&str>| {
            self.marked && self.role.as_deref() == Some(k) && self.owner.as_deref() == o
        };
        // Choosing whose mercenary it is keeps the job already given.
        let merc = |o: Option<String>| MarkAsk::Role(Some("mercenary"), o, self.merc_type.clone());
        menu = menu.label(self.name.clone());
        menu = item(
            menu,
            "Player".into(),
            is("player", None),
            MarkAsk::Role(Some("player"), None, None),
        );
        for o in &self.owners {
            menu = item(
                menu,
                format!("{o}'s mercenary"),
                is("mercenary", Some(o)),
                merc(Some(o.clone())),
            );
        }
        menu = item(
            menu,
            "A mercenary, owner unknown".into(),
            is("mercenary", None),
            merc(None),
        );
        for o in &self.owners {
            menu = item(
                menu,
                format!("{o}'s pet"),
                is("pet", Some(o)),
                MarkAsk::Role(Some("pet"), Some(o.clone()), None),
            );
        }
        menu = menu.separator();
        {
            // The job: choosing one makes it a mercenary, keeping the owner
            // if it already was one.
            let (on, name, current) = (on.clone(), self.name.clone(), self.merc_type.clone());
            let owner = (self.marked && self.role.as_deref() == Some("mercenary"))
                .then(|| self.owner.clone())
                .flatten();
            let label = match current
                .as_deref()
                .and_then(|t| norrlog_api::MERC_TYPES.iter().find(|(v, ..)| *v == t))
            {
                Some((_, l, _)) => format!("Mercenary type: {l}"),
                None => "Mercenary type".into(),
            };
            menu = menu.submenu(label, window, cx, move |mut sub, _, _| {
                for (v, l, _) in norrlog_api::MERC_TYPES {
                    let (on, name, owner) = (on.clone(), name.clone(), owner.clone());
                    sub = sub.item(
                        PopupMenuItem::new(l)
                            .checked(current.as_deref() == Some(v))
                            .on_click(move |_, _, cx| {
                                on(
                                    name.clone(),
                                    MarkAsk::Role(
                                        Some("mercenary"),
                                        owner.clone(),
                                        Some(v.to_string()),
                                    ),
                                    cx,
                                )
                            }),
                    );
                }
                sub
            });
        }
        let (on, name, class) = (on.clone(), self.name.clone(), self.class.clone());
        menu = menu.submenu(
            match &class {
                Some(c) => format!("Class: {c}"),
                None => "Class".into(),
            },
            window,
            cx,
            move |mut sub, _, _| {
                for (c, _) in norrlog_api::CLASSES {
                    let (on, name) = (on.clone(), name.clone());
                    sub = sub.item(
                        PopupMenuItem::new(c)
                            .checked(class.as_deref() == Some(c))
                            .on_click(move |_, _, cx| {
                                on(name.clone(), MarkAsk::Class(Some(c.to_string())), cx)
                            }),
                    );
                }
                if class.is_some() {
                    let (on, name) = (on.clone(), name.clone());
                    sub = sub.separator().item(
                        PopupMenuItem::new("Not known")
                            .on_click(move |_, _, cx| on(name.clone(), MarkAsk::Class(None), cx)),
                    );
                }
                sub
            },
        );
        if self.marked {
            menu = menu.separator();
            menu = item(
                menu,
                "Take the mark back".into(),
                false,
                MarkAsk::Role(None, None, None),
            );
        }
        menu
    }
}

/// The class beside a name, "ROG", when anybody said it.
pub(crate) fn class_tag(r: &MeterRow) -> Option<AnyElement> {
    let abbrev = norrlog_api::class_abbrev(r.class.as_deref()?)?;
    Some(tag(abbrev, MUTED).into_any_element())
}

/// The "⋯" beside a name: the mark menu, for anyone who does not know to
/// right-click the row.
pub(super) fn mark_menu(t: MarkTarget, on: OnMark) -> AnyElement {
    use gpui_component::menu::DropdownMenu as _;
    let button = Button::new(SharedString::from(format!("mark-{}", t.name)))
        .label("⋯")
        .ghost()
        .xsmall()
        .tooltip(if t.marked {
            "Marked by you. Change what this is, or take the mark back. Right-click the row does the same"
        } else {
            "Say what this is: a player, or whose mercenary or pet, and its class. Right-click the row does the same"
        })
        .dropdown_menu(move |menu, window, cx| t.menu(menu, &on, window, cx));
    // The row itself opens the ability breakdown on a click; the menu's
    // click is not that.
    div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(button)
        .into_any_element()
}
