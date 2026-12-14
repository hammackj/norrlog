# How Norrlog works

The engineering notes behind the parser: what each part does and why, the
daemon's API, and how far to trust each number. For installing and running it,
see the [README](../README.md).

## What it reads, and how

**Real-time following.** The daemon reads the whole log for history, then polls
every 250 ms for appends. Partial lines are withheld until their terminator
arrives (the client flushes mid-line), CRLF is handled, and truncation or
replacement — a new session reusing the same filename — is detected and
restarted from the top rather than seeking past the end. Every update is pushed
to connected clients over WebSocket, so the overlay and GUI never poll.

**DPS by encounter.** Combat is segmented into encounters automatically (a
12-second lull ends a fight; zoning always does). Per-actor damage, DPS, HPS,
crit rate, accuracy, damage taken, deaths, and a full per-ability breakdown with
average/max/crit for every spell, song, and melee skill.

**Charm tracking.** Charmed creatures are identified from the pet-attack
announcement (`… told you, 'Attacking … Master.'` — only something you control
calls you Master) and released when the charm song wears off. Their damage is
credited to you *while charmed only*, reported separately from your personal
damage so neither number is misleading.

**Pets, and whose they are.** A summoned pet answers that same announcement
word for word, so the line proves ownership but not the kind. Three things
resolve it: the spell database confirming a charm actually landed, the naming
convention (`Brennagh`s warder`), and `/pet leader`, whose reply — `Xabarn
says, 'My leader is Brennagh.'` — is the only line that attributes a pet
outright. That last one also covers other players' pets, so a group meter can
name the owner instead of listing unfamiliar creatures. A pet with a generated
name that has never been asked is labelled just **pet**: it fights for you and
its damage counts, but nothing in the log says how it came to be yours, and
claiming a charm would invent a spell that was never cast. Type `/pet leader`
once and it is pinned down for the rest of the session.

All of a summoned pet's damage counts toward its owner, because it was never
anything else; a charmed mob only counts for the time it was held.

**Buff timers.** Real durations, not guesses. The game ships `spells_us.txt`
(duration formula + cap per spell) and `spells_us_str.txt` (the flavour text
shown when an effect lands and expires), so the parser works backwards from
"Your feet move faster." to the actual spell and computes its duration for your
current level.

**Class detection.** EverQuest Legends characters hold three classes at once,
and the combination changes over a character's life. Classes are inferred from
the spellbook — the game's own data records which of the 16 classes may cast
each spell, so a single-class spell is conclusive — plus class-defining skills,
which is the only way pure-melee classes (warrior, rogue, monk, berserker) can
be detected at all. Evidence is timestamped and scored within a window, so a
class you have since dropped does not linger.

**Historical browser.** Search and filter every encounter by mob, zone, date, or
minimum duration; open any fight for its full breakdown.

**Fight timeline.** Totals say what you did; the timeline says when. Every one
of your actions is kept in order for the most recent fights and drawn as one
lane per ability — hits, crits, misses and resists on a time axis — so a burn
window, a proc chain firing together, or a dot resisted halfway through is a
shape rather than a number. Long fights state how much they had to drop.

**Fight, session, or zone.** The same meter, healing and damage-taken panels
answer for one pull, for everything fought since you logged in, or for the
current zone. Rates in the wider scopes are per second *of combat* — an
evening is mostly running about, and dividing by wall clock describes nothing.

**Sound alerts.** Rules that watch the log and make a noise: a substring of a
line, a regular expression, a typed happening (a charm broke, a raid target
died, someone sent you a tell), or a buff crossing a threshold. Build one by
clicking a line you just watched scroll past. Sounds are synthesised rather
than shipped, so there is nothing to download, and anything can also be spoken
aloud. Nothing fires while the backlog is being read, so starting the app is
silent no matter what is in the log.

## API

| Endpoint | Purpose |
|---|---|
| `GET /api/snapshot` | Current state: encounter, meter, buffs, classes, totals |
| `GET /api/encounters` | The followed log's fights: `?search=`, `?zone=`, `?since=`, `?until=`, `?min_duration=`, `?build=`, `?difficulty=`, `?limit=`, `?offset=` |
| `GET /api/encounters/stored` | Every fight history.db keeps for the followed character, from every log read so far, with the same filters. Each row lists the logs that hold it (`sources`). `id` is set only when the followed log holds the fight; detail for any other fight needs its log followed again |
| `GET /api/encounters/:id` | Full breakdown for one fight |
| `GET /api/hello` | Who this daemon is, what it follows, and its API version |
| `WS /api/events` | Typed live events: zoning |
| `GET /api/panels` · `PUT`/`DELETE /api/panels/{id}` | Panels other apps put up for the overlay |
| `GET /api/classes` | Detected classes with evidence |
| `GET /api/session` | Every fight of the session as one meter — `?scope=zone` for the current zone |
| `GET /api/alerts` · `POST` | Alert rules; `POST /api/alerts/delete` removes one |
| `GET /api/lines` | Recent log lines — `?since=` a sequence number |
| `GET /api/search` | Lines in the log that match `?q=`, newest first. `regex=1`, `case=1`, `limit=` (200, at most 1000), `before=` a line number for the page before, `log=` another `eqlog_*.txt` in the same folder |
| `WS /ws` | Live snapshot stream |

## Layout

```
crates/norrlogd/          daemon: follower, history, HTTP/WebSocket API, overlay assets
crates/norrlog/           the desktop app (GPUI)
crates/norrlog-client/    attach to or start the daemon, typed API calls
packaging/                desktop launcher, icons, AppImage build
```

The parser and engine are in the
[norrlog-engine](https://github.com/hammackj/norrlog-engine) repository:

```
crates/norrlog-core/    parsing, encounters, spells, class inference
  src/event.rs              typed event model
  src/parser.rs             regex rule table (RegexSet dispatch)
  src/encounter.rs          segmentation + combat aggregation
  src/spell.rs              spell database, duration formulas, buff resolver
  src/class.rs              class inference
crates/norrlog-engine/    the engine: every tracker wired together, one Engine per log
crates/norrlog-api/       the API's types, shared by the daemon and its clients
```

## Notes on accuracy

**Unread lines run 0.1–7%** of the lines the client stamped, measured with the
game's spell file: 2.5% on a 4.8-million-line Legends log, 0.1–7% across six
live EverQuest logs (the high one is mostly creature emotes). The figure is
against stamped lines because the client spills a long alternate-advancement
description across unstamped continuation lines, which the daemon appends to
the description they belong to rather than counting as unread.

Most of the old tail was spell flavour text landing on somebody else —
"Zibekab looks valorous." No regular expression can find where the creature's
name ends and the text begins, so the spell database is asked. What remains is
mostly creature emotes, per-creature strings with no list to check against.
Run `norrlog-coverage <log> 40 <game dir>` (in norrlog-engine) to see exactly what is unhandled on your
own log.

**Buff identification is ambiguous by nature.** The client never names the spell
when an effect lands — it prints flavour text, and ~54,000 spells share only
~13,000 distinct strings ("You feel replenished." maps to 29 different spells).
The resolver scores candidates using the preceding cast line, then the
character's known repertoire from memorised spells, then rank equivalence.
On a real 595k-line log this identifies **93% of landings confidently**; the
rest are flagged with a `?` in both UIs rather than presented as fact.

**Timestamps carry no timezone.** EverQuest writes local time with no offset, so
timestamps are parsed as UTC and compared within that domain. Every use is a
difference or an ordering, so this is exact — and it avoids DST discontinuities
entirely. Displayed times are formatted back in UTC to recover the wall clock
the player actually saw.

**Warriors cast nothing.** A pure-melee class contributes no spell evidence, so
its detection rests entirely on the curated skill table in `class.rs`. That
table deliberately omits skills every melee class trains (Defense, Offense,
Dodge, 1H Slashing) because they carry no signal.
