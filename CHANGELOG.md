# Changelog

## 0.6.7 (2027-01-01)

- **Slayer tab.** The character's slayer achievements, closest to done
  first, each with a bar, how many kills are left, and what it still
  wants: the creatures and how many of each, or the achievements still to
  complete. Subtabs for Conquest, Special, Skill and General, and the
  finished ones under Done. It reads the client's `/outputfile
  achievements` dump; in Legends every alias's dump, keeping the larger
  count of each, and in EverQuest the character's own.
- zbus 5.19.3, for RUSTSEC-2026-0752 (a deadlock could stop Norrlog
  answering on D-Bus).

## 0.6.6 (2026-12-31)

- **Chardok Royals** on the Lockouts grid, a Kunark raid: ``Prince
  Selrach Di`Zok``, Overking Bathezid and ``Queen Velazul Di`Zok`` lock it
  as one, as their Fragment of the Void task counts them, and it counts
  toward the Kunark reincarnation token.
- zbus 5.19.2 and zvariant 5.15.2, for RUSTSEC-2026-0740 and
  RUSTSEC-2026-0741 (a D-Bus message could cut Norrlog off from the bus or
  use up its memory).

## 0.6.5 (2026-12-29)

- **Dungeon crawl on the Dashboard** (Legends). While you are in a crawl,
  the Dashboard shows it: the time so far, ticking, against your usual and
  best time for that dungeon and tier; a progress bar filled by kills
  against the average of your past runs there; your pace (ahead or behind
  your usual time at this point, and about how long is left); and the
  run's kills, experience, motes with motes an hour, ability points, coin
  and items. Copy image and Save image share it as a card.
  Stepping out (a death, the bank) keeps the run, marked outside the
  instance with the clock still going; being removed from the instance
  ends it.
  Until a crawl's completion line the box is called "This instance": a
  crawl and an instance made to farm log alike until then (no task or
  other line marks a crawl's start).
  A **Not a crawl** button, for an instance you are farming, drops what
  measures it against past crawls (the kills progress bar, the pace and
  the usual time) and keeps the rest; remembered across restarts, undone
  with It's a crawl or by a completion line.
- The Last run tiles sit in an even grid, as the new box's do.
- A crawl run's coin now counts loot auto-sold on pickup, with the
  auto-sold part noted under it, on the Last run card and the Dashboard
  box. Stored runs are counted again from the logs.
- Each crawl run counts the **rares** killed in it (by you or your group;
  a crawl's completion asks for some), noted under Kills: "2 rares · no
  deaths", on the Last run card and the Dashboard box. A rare is one your
  /con called so. Stored runs are counted again from the logs.
- Reincarnation tokens: a dungeon crawl counts once a week per dungeon,
  as the token wants five different ones (Fear twice is one); raids
  already counted that way. Each kind says so under its count.
- A raid reincarnation token takes three different raids of its era a
  week, not five.
- **Rare spawns on the Dashboard** (Legends). In your own instance
  ("<place> - Solo", "- Group" or a tiered one you said is Not a crawl),
  each rare you kill gets a countdown to its respawn: 9 minutes in
  classic zones, 22 in Kunark's. Once the time is up it says how long it should have been up.
  A rare is any creature your /con has called "a rare creature".
  Copy image and Save image share the timers as a card.

## 0.6.4 (2026-12-27)

- **Last run** (Legends). The Dungeon Crawls tab shows the newest run the
  tier tabs and dungeon filter leave, with everything it gave: its run
  time, the experience its kills stated, whether the reward chest gave
  experience (the log gives no amount), motes by tier, kills and deaths,
  ability points, coin and items. Copy image and Save image share it as a
  card. The By level grid has a Last run choice too, each cell's tooltip
  names the last run of that range, and every cell shows its average run
  time under its figure.
- **The motes table looks back as far as you choose**: All, This week (from
  the Tuesday reset), Today, Last 6 hours or Last hour. Copy image and Save
  image share it as a card.
- Every log is read once more on the first start, to count each run's
  kills and experience.
- `cargo audit` allows RUSTSEC-2026-0724 (zbus stops reading a D-Bus
  connection on an unknown header field) until GPUI moves to zbus 6.9;
  see `.cargo/audit.toml`.

## 0.6.3 (2026-12-26)

- **The Bestiary is back**, for both games. One entry per creature and zone,
  and on its card a tab per difficulty (All, then D0 to D4 in Legends) with
  your personal drop rates: every item seen on its corpse, taken or left,
  over your kills of it at that difficulty. The card also has its level from
  considers, health from the damage it took, its largest hit, the spells it
  used and its melee against you. Copy image and Save image share the card.
  Kills and loot count the followed character and its other names (a
  Legends alias, a live persona), and the search finds a creature by an
  item it drops.
  The tab groups the creatures once when a report arrives, not on every
  frame, and the daemon only sends the report again when something in it
  has changed.
- **Find the quests for an item** (Legends). The Quests tab has a search
  box: type part of an item's name and it lists every quest, in every
  class, that asks for it, with the item lit in each. A quest's name or
  reward is found too. The Show filter still applies.

## 0.6.2 (2026-12-24)

- **Dungeon crawls by level** (Legends). The Dungeon Crawls tab's By level
  view puts each dungeon and tier against the level range you completed it
  at (1–4 up to 50–54, then 55), in waterfall order. Each cell shows motes
  an hour, motes a run or runs; the best of each range is starred and the
  rest are shaded against it. Rows can be hidden, and Copy image shares the
  grid. The idea was taken from a Discord screenshot.
- **Kunark raids count toward Void-Touched Potential** (Legends). Every raid
  pays it, three a week under one cap, but a Kunark raid writes no line for
  it, only its fragment task's update. That update now counts one, while the
  week is under three. On Lockouts the Kunark rows have a VT
  column beside VF, lit for each raid that paid it this week.
- **No more Notes sections.** The collapsed Notes under the tabs' panels
  are gone.
- **One Mac download for Apple Silicon and Intel.** The macOS disk image
  is now universal (`norrlog-<version>-universal-macos.dmg`) and is built on
  GitHub's Intel Mac runners, since the Apple Silicon ones kept cancelling
  the build for lack of capacity. The updater takes it on either kind of Mac.

## 0.6.1 (2026-12-23)

- **Your level after a race change** (Legends). Changing to a race you have
  not levelled puts you back to its level, and the log says nothing; the
  next `/who` does. The level shown now follows that `/who` down (the
  classes keep theirs), and your dings raise it until the race catches up.
- **Classes level together** (Legends). A ding your classes are tied for
  is all of theirs, so a new character's three classes follow its dings
  rather than leaving them uncredited. Your level is the lowest of the
  three, and of the race.
- **Aliases are picked, not typed** (Legends). Settings › General ›
  Aliases lists every character with a log on the followed server, with
  when each was last written and which is followed: tick the names that are
  one character, make one the main, and Save. A name with no log yet can
  still be added by hand.
- **Follow whichever alias is being played** (Legends). Settings ›
  General › Aliases has a box, on by default: when another of the
  character's names writes to its log (logging in does at once) while the
  followed one is quiet, Norrlog switches the daemon to that log within a
  few seconds, as choosing it under Log file would.
- **Reincarnation tokens on the Lockouts tab** (Legends). This week's count
  toward each token: five dungeon crawls in Guk, Sol B, Permafrost, Kedge
  Keep, Fear, Hate, the Hole or Nektropos Castle (any tier) for a Dungeon
  Crawler's Reincarnation Token, and five classic raids or five Kunark
  raids for a Void-Touched Reincarnation Token, five different raids (a
  raid counts once a week, whatever its tier), with what counted, when the task was taken and last
  updated, and the tokens held by the newest `/outputfile inventory` dump.
- **Motes is a tab of its own** (Legends only), the mote ladder, out of
  Loot.
- **Dungeon Crawls is a tab of its own** (Legends only), with a tab for all
  tiers and one each for D0 to D4 (and any other tier run), each with its
  run count. Each shows the runs, motes, average and fastest run, motes an
  hour and the best run, the motes those runs gave by tier, and the table
  by dungeon or every run, filtered by dungeon and sorted as before.

## 0.6.0 (2026-12-19)

- **The Loot tab is back.** Every item seen dropping, taken or left, with
  its drill-down (who dropped it, per kill, where, what it sold for), this
  session's haul, coin by day and zone for the followed log, and the
  Legends mote ladder. No merchant prices: they came from the removed
  tradeskill record.
- **A Quests tab for the Plane of Sky** (Legends). Held counts come from
  the log and, where one is in the game folder, the character's
  `/outputfile inventory` dump. Turn-ins are stored in the history again;
  ones stored before quest tracking was removed are read back. No eqldb
  icons, links or site record. Settings › Display turns it off.
- **Legends aliases.** Settings › General names the other names a
  character plays under (kept in `aliases.json` in the config folder). Each
  alias's log is filed under the character: its fights, class levels and
  Sky turn-ins, and its loot, coin and Sky holdings count in the Loot and
  Quests tabs beside the followed log. The newest inventory dump of any of
  the names tops up what is held. Logs already read are read once more on
  the first start, so what they saw of loot and coin is kept.
- **Dungeon crawls** (Legends). Loot › Motes lists each dungeon by tier:
  completed runs, motes per run in all and
  by tier, the best and worst run, and minutes per run. A run is one
  instance from entering it to leaving after the completion line, reward
  chest included; aliases' logs count. The first start after updating
  reads the logs whole once more, as checkpoints from before lack it.
- **A Lockouts tab** (Legends), the old Dashboard lockout card as a tab:
  each raid by tier on its weekly (Tuesday 10:00) and daily (10:00)
  lockout, Void-Touched Potential 3 a week and Void Fragment of the Beyond
  2 a week, with what paid each and the tasks taken but not yet paid.
  Classic raids (Void-Touched Potential) and Kunark raids (Void
  Fragments) are shown apart, each with its reward. Veeshan's Guardians
  and Drusella Sathir are on the grid; a raid's
  fragment counts once a week however many of its named update the task.
  Every log of the character counts. The week is today's, even when the
  followed log was last played days ago.
- **Fragments of Potential count as motes**, on the ladder after each
  tier's Motes and in the dungeon crawl table ("Major frag.").
- **Legends' level cap is 55** (engine). At 50 a class read as capped, so
  a level-up past it was not put down to any class.
- **Dungeon crawls filter and sort.** Pick a tier (D4 alone, say) or one
  dungeon, and sort by most runs, most motes a run, fastest or most motes
  an hour; a motes-an-hour column is added, and the header's totals follow
  the filters. **Copy image** and **Save image…** put the table, as
  filtered and sorted, on the clipboard or in a PNG to share, as the
  fight meter's do.
- **Every crawl run on its own.** The Dungeon crawls panel has two tables:
  By dungeon, and Every run, which lists each run with when it finished,
  its level, motes, time, motes an hour and motes by tier. The same
  filters, sorts (newest first in place of most runs) and Copy image work
  on both.
- **Settings is a tab again**, the last in the bar, instead of File ›
  Settings…; the File menu is gone (closing the window quits). Its
  sections are subtabs drawn as the Loot tab's are.
- **An alias's history moves to its character.** What a log stored
  before its name was made an alias stayed under that name, and a log
  already read is not read again, so its Sky turn-ins read as never made
  and its fights, class levels and loot were missing. The daemon now files
  them under the character when it starts, after copying the history to
  `history.db.before-alias-fold-<time>`.

## 0.5.2 (2026-12-14)

- **Legends spells are categorised again** (engine). Since the December
  Legends patch the spell file's category was read from the wrong column,
  so every Legends spell came out as Other. The Shaman panel then said "No
  slow, malo or dot of yours on anything" while they were ticking.
- **Spell durations use the level from `/who`** (engine). A log with no
  "Welcome to level" line timed every spell at level 1, so Turgur's
  Insects vanished from On others after 6 s.
- **Class panels list only what the character can have** (engine). Buffs
  and timers above the character's level, or missing from the game's
  spell file, are left off until the log shows them used. A Legends or
  low-level shaman no longer sees a page of "not seen" rows and a red
  "Talisman of Unity missing".

## 0.5.1 (2026-12-14)

- **Opening Norrlog no longer re-reads a long log for minutes.** Reading a
  log from the top slowed down as it went when the log never stated a
  class (no `/who`, class channel or spell set in the last day): a 460 MB
  Legends log took over ten minutes, so closing the app before it finished
  meant starting over next time. The same log now reads in about 20 s
  (engine).
- **A new release keeps the startup checkpoint** when it changes nothing
  about how lines are read. A version bump alone used to throw it away, so
  the first start after every update read the whole log again.

## 0.5.0 (2026-12-14)

- **`norrlogd --version`** (or `-V`) prints the version and exits, touching
  no config or history.
- **Fights from earlier logs can be found again.** Encounters → Show →
  "every log" lists every fight history.db keeps for the character, not
  only the followed log's, through the new `/api/encounters/stored`.
  Hovering a fight shows which logs hold it. Its detail opens when the
  followed log is one of them.
- **Exports match the list.** The .md and .csv exports now apply the zone,
  build, tier, duration and time filters the list shows.
- **Switching logs starts Search and Encounters over.** "Show older" no
  longer pages the old log into the new one's results, and a fight left
  open from the old log is closed.
- **Marks that applied but did not save say so** beside the control
  (Settings, the Dashboard meter and the fight meter), until a save works.
- **A bad correction is refused.** A misspelled buff mark, role, class or
  mercenary type now gets an error and leaves the existing mark as it was;
  only an empty value clears it.
- **Imported triggers with the same folder and name are both kept** (GINA
  and EQLogParser). Before, the second replaced the first. The import
  report now counts what was actually saved.
- **Alerts stay muted when their preferences can't be read**, and the
  reason shows beside the sound controls. Failed saves are reported, and
  two windows saving at once no longer share a temporary file.
- **A log that can't be opened is tried again**, waiting up to 30 s
  between tries, instead of leaving the daemon running with nothing
  reading. `/api/hello` says why in `log_error`.
- **A stalled daemon can't hold up a restart.** Stopping it waits 5 s at
  most, and a restart that fails says so instead of quietly reattaching to
  the old daemon.
- **History upgrades recover if they were interrupted.** A history.db
  whose upgrade was cut off no longer runs without history on every start.
  A fight or zone the startup repair removed no longer comes back when
  another log is read.
- **A `--log` path that isn't valid text** (Unix) no longer crashes
  `norrlogd`.
- **The README says what to back up.** It lists history.db (it holds class
  levels entered by hand and the alert rules) and `eqlparser-gui/config.json`.

## 0.4.0 (2026-12-13)

- **Norrlog is a combat parser now.** Everything that was not about
  fighting is removed: the Loot, Experience, Tradeskills, Forage, Bestiary,
  Achievements and Tells tabs; the Dashboard's lockout and mission cards;
  the Character page's coin; the raid-history export in Settings; the XP and
  motes overlay panels (in the app and the OBS overlay); and with them
  `/api/loot`, `/api/loot/item`, `/api/coin`, `/api/experience`,
  `/api/lockouts`, `/api/missions`, `/api/tradeskills`, `/api/forage`,
  `/api/items`, `/api/drops`, `/api/bestiary`, `/api/history`,
  `/api/export`, `/api/tells`, `/api/aa`, `/api/achievements`,
  `/api/xp-bar`, `/api/pickups` and `/api/bags`. The daemon no longer reads
  inventory dumps or recipe books, and `--shots` is accepted and ignored.
  The history keeps fights, stated class levels and alerts; the other tables
  an older history.db holds are left as they are and no longer read.
  Fights, meters, charts and exports, healing and tanking, class panels and
  timers, alerts, triggers and sounds are unchanged.
- **Quest tracking is gone.** The Quest Tracker tab (quest lines, Plane of
  Sky, Epics), the Character page's task list, the Dashboard's Plane of Sky
  bars and the overlay's Sky and quest-item panels are removed, with
  `/api/tasks`, `/api/sky`, `/api/guides` and `/api/questlines`.
- **No more eqldb or eqdb.** Norrlog no longer asks either site for items,
  spells, icons, recipes or guides, and builds no contribution bundle:
  `/api/bundle`, `/api/item`, `/api/item-brief`, `/api/item-icon`,
  `/api/wiki`, `/api/item-ids` and `/api/raid-kills` are gone, and with
  them `--bundle-out`, `--record-out` and `--contributor` (which now stop
  with an error) and `--eqdb` (accepted and ignored). Item hover cards are
  removed; spell cards show what the game's spell file says. The history
  and its in-app pages are unchanged.
- **Packet capture has left Norrlog** for a project of its own; the last
  build hooks for it are removed.
- **Item ids are no longer kept.** The item-id record (`item-ids.json`,
  swept from inventory dumps and loot filters) is gone, and
  `--adopt-item-ids` now stops with an error.
- **Say-markers are no longer read.** `--EQLCartographer--` and
  `-- EQLDB --` blocks are ignored and no longer written to the history.
- **Alerts on the overlay can be switched off from Settings.** A new
  "Alerts and their timers" tickbox on each overlay card hides the banners
  and countdowns alerts draw above the panels; the alerts still sound.
  Before, only typing `alerts=0` into the options did it.
- **Turn-ins keep their offer and hand-in counts.** The stored faction
  history and the bundles sent to eqldb said every turn-in was offered 0
  times and handed in 0 times: the counts were kept under the lowercased
  names and looked up under the game's spelling. Counts already stored
  read back right now; engine `61e608b` fixes the per-log report.
- **The incoming damage report shows one row per attacker** across fights
  ("A giant" and "a giant" were two). Engine `adf40fa`.
- **More daemon tests.** `norrlogd` line coverage went from 75% to 85%:
  the quest, fight and item endpoints (from 21–39% to 93–99%), the stored
  record, and the command line.
- **Bundle drops say their server, and logs are named as eqldb names
  them.** Each drop row carries the server it was looted on (the ruleset
  is left to eqldb). A log in `logs` is named by eqldb's id for it, the
  first 16 hex digits of the SHA-256 of its first 64 KiB, not its path,
  and only logs that gave the bundle some row are listed. Recipes the
  report costed from the book go as combines: a bundle carries only what
  the log observed. Engine `69518dd`.
- **A Legends bundle lists only Legends logs, and its recipes have their
  skills.** `--bundle-out` named every log in the history, live
  EverQuest's included, in `logs`; it now names only the game's own.
  It also never fetched the game's recipe book, so a combine the log
  gave no skill for came out with none; it now fetches it as the daemon
  does.
- **Bundles carry what was made** (Legends). A whole read keeps the log's
  tradeskill report in the history, and `--bundle-out` puts the fullest
  one into `observed_recipes`: costed recipes, and every other product
  made with its combines, successes, failures and skill-ups. One report,
  not a sum, as eqldb's own export does: the costs are one character's
  averages. Before, bundles never carried them.
- **A long log's first read no longer slows down as it goes.** With the
  spell file loaded, every line tallied all the class evidence seen so
  far. Four Legends logs (380 MB) that took hours now read in about a
  minute. Engine `8c8486c`.
- **Class panels time AAs from their first use** (live EverQuest). The
  server keeps AA recasts to itself, so a panel used to learn one only
  after the game said "You can use the ability … again in". The daemon
  now reads the played class's AA recasts from eqdb.hammackj.com
  (`/api/aa`), once per class, and the panel counts an AA down from its
  first use; a recast learnt in play still wins. With `--eqdb off`, or
  for Legends, nothing is fetched. Engine `b085b72`.

## 0.3.1 (2026-12-07)

- **An older stated class level no longer overrules a class the log
  showed but the loadout leaves out.** The resume check from #60 looked
  only at the classes the level report lists, which leaves out a class
  with evidence in the log (a proficiency achievement, say) that was
  never declared and is not loaded now; for that class an older manual
  level still replaced the newer reading. The check now asks the engine
  for any class's level and evidence time.

- **A load window no longer hides the followed log's stored creatures,
  and both coin and the bestiary say when they cover only the window.**
  Started with `--since`, the bestiary left out what the log's last
  whole read stored, so its creatures counted only the window. Each
  creature now takes whichever reading saw more of it, and its health
  takes the stored samples from before the window. When the log has no
  whole read on file yet, the coin report and the bestiary are marked
  partial: the Loot tab shows all-time coin as "≥" a floor, and the
  Bestiary says this log counts only its load window until it is read
  whole.

- **Settings says when a class module change was not saved.** Adding or
  removing a module's preset alert, or switching a module on or off,
  ignored the daemon's answer, so a change the history database refused
  looked done until the list reloaded, and the reason was shown nowhere.
  The daemon's reason now shows under the Class modules list, as the
  Alerts tab shows a refused alert, until the next change there works.

- **Sky turn-ins in the same second are both kept.** Two complete
  turn-ins of one quest within a second counted two while the log was
  read but were stored as one, so the history (and the count after a
  restart) lost one. Each is now stored with its place in that second;
  turn-ins already stored stay as they were.
- **The daemon no longer says it is ready while it restores a
  checkpoint.** It marked itself busy reading the log only once the log
  was open, after a checkpoint had been restored (which reads the part
  of the log it covers back for tells) or a load window's start found.
  Until then `/api/hello` reported it ready, and with no app connected
  the idle exit could stop it part-way. It is busy from the start now,
  until the first read is done, however that ends; waiting for a log
  the game has not made yet still does not count as busy.

- **A restart no longer puts a class back to an older stated level.**
  A level entered by hand was applied again over the checkpoint a
  restart resumes from, even when the log had since shown the class
  higher (a `/who`, say). With nothing new to read, the class stayed at
  the old number and later level-ups were credited elsewhere, so a
  stated Warrior 20 overtaken by a 130 came back as 73. A stated level is
  now applied over a checkpoint only when it is newer than what the log
  showed, or higher; a level entered after the last checkpoint still
  survives a restart.

- **A line with no end no longer fills memory.** A damaged stretch of
  log with no newline in it (a crash can leave megabytes of zeros) was
  held whole while the daemon followed the log, looked for where a load
  window starts, or searched it, before anything checked its size. Every
  reader now keeps at most 64 KiB of a line and reads past the rest. A
  longer line is cut there and still handed on, the way a full read of
  the log has always cut it, so following and searching a log see the
  same lines a full read does; before, following dropped a line over
  1 MB whole.

- **A folder named like a log is no longer taken for one.** A directory
  called `eqlog_<name>_<server>.txt` in the Logs folder counted as a log
  by its name and modified time, so it could be picked as the newest log
  to follow, and a whole-folder `--logs-dir` export stopped with "Is a
  directory". Only files (or links to files) count now, in the daemon,
  its log list and the desktop app alike.
- **A load window too long for the daemon no longer stops it.** The app
  took any whole number of hours or days up to six digits, but the
  daemon refuses anything over ten years, so a saved `3651d` stopped the
  daemon at every start. The app now checks a saved window with the
  daemon's own rules, and one it would refuse is left out (the whole log
  is read) and flagged in Settings.

- **An alert edit or delete that was not saved says so.** When the
  history database refused a change, the daemon still answered as if it
  had worked: an edited rule ran until the next restart, and a deleted
  one vanished from the list only to come back. Now a change is made
  live only once it is saved; one that is not is an error, the rule
  stays as the database has it, and the Alerts tab says why.
- **One log is one log in the history, however its path is written.**
  Each log's rows were stored under the path exactly as given, so
  `eqlog_X.txt` and `./eqlog_X.txt` were two logs, each with its own
  copy of the loot, coin and kills, and a bare file name from two
  folders was taken for one log. Paths are now made absolute before
  anything is stored, and a whole read of a log takes over what was
  stored for the same file under another name (through a link, or a
  relative path from before). A log renamed when archived, or a copy of
  one, keeps its own history.

- **A fight two logs hold keeps the fuller reading, in either order.**
  The stored fight was whichever log was read last, so reading a
  shortened copy after the full log cut the fight's damage to the
  copy's, and the same two logs gave different history depending on
  which came first. Each log's reading of a fight is now kept with its
  claim, and the fight shown is the fullest of them (most damage, then
  longest); when the log with that reading lets the fight go, the
  other log's reading takes its place. Fights already stored keep their
  figures.

- **All-time coin no longer shrinks when the daemon starts with a
  shorter window.** Started with `--since`, the daemon counted only the
  window's coin for the log it follows and left out what the history
  had stored for the whole of that log, so a one-hour window turned
  5,000 copper on file into 3,000. The stored log now stands for itself
  and the window adds only the coin after it. A window over a log with
  nothing stored still has only the window to count, until the log is
  read whole.
- **A record export keeps each game's skill ceilings apart.** The skills
  aggregate was merged by skill name and every row stamped with the
  latest run's game, so reusing one `--record-out` directory for both
  games filed one game's ceilings as the other's: an EverQuest Foraging
  of 124 became Legends' after a Legends log with no skill lines at all.
  A `skills.json` that says another game, or no game, is now refused
  before anything is written; a directory used for one game is written
  exactly as before.

- **A record export no longer replaces a skills file it could not read.**
  `--record-out` folds each log's skill ceilings into `skills.json`, and
  a file it could not read, that would not parse, or with a row it did
  not understand was quietly treated as empty and written over; a value
  too large for a skill was cut down without a word. Now only a missing
  file starts empty. Anything else stops the run before it writes
  anything, naming the file, and the aggregate is read, merged and
  written under a lock (`skills.json.lock`) through a staging file and a
  rename, so two exports into one directory take turns and a failed
  write leaves the old file whole.

- **A bundle export can no longer be written over the item-id record or
  an inventory dump.** `--bundle-out` refused a destination that was one
  of the logs or the history database, but not the item-id record or the
  dumps and loot filters it sweeps, and a bundle aimed at `item-ids.json`
  replaced the only copy of ids whose dumps were gone. Every game's
  record and every id-bearing file in `--game-dir` are now refused too,
  before anything is read and again just before the write, including a
  record not yet written under another spelling of its path.

- **Item ids from EverQuest no longer go into a Legends contribution.**
  One item-id record was kept for whichever game was being read, and
  every id in it went into the Legends bundle, so ids read from a live
  EverQuest install were sent as Legends' and stayed in every later
  Legends bundle. Each game now keeps its own record: Legends keeps
  `item-ids.json`, EverQuest uses `item-ids.everquest.json`, and a run
  whose game is unknown uses `item-ids.unknown.json`. An `item-ids.json`
  that says it is another game's is moved to that game's file the first
  time it is opened (said in the log), a record is never opened for a
  game it does not declare, `--adopt-item-ids` refuses another game's
  record, and a bundle takes only a record that says it is Legends'.

- **Item ids saved by one process are no longer erased by another.**
  The daemon and the one-shot commands (`--bundle-out`,
  `--adopt-item-ids`) each kept their own copy of the item-id record and
  wrote it over the file whole, so a daemon that had read the record
  before an adoption erased the adopted ids on its next save, and two
  writers at once shared one staging file. Every write now takes a lock
  beside the record, reads what is on disk, folds on top of it and saves
  through a staging file of its own; a daemon also picks up what another
  process saved at its next sweep.

- **A bundle export no longer deletes a staging file it did not make.**
  `--bundle-out` staged its file under a name made of the destination and
  the process id, and when that name was already taken (left by an
  earlier run that had the same id) it gave up and removed the file it
  had run into. It now names each staging file for the write as well,
  steps past a taken name, and only ever removes its own.

## 0.3.0 (2026-12-07)

- **Packet collection has left this repository.** The capture crates,
  the daemon's `collect` feature and the app's Collector tab are no
  longer part of Norrlog; published builds never included them.
- **A mission tracker on the Dashboard.** Every mission (or other task)
  the game puts on a replay timer is listed with when it can be done
  again and how long that is, soonest first, from "You have received a
  replay timer for ..." and the game's later reminders. One that has run
  out stays a day, marked ready. Shown for live EverQuest, and in any
  game once a replay timer turns up. `GET /api/missions` serves it.

- **The parser and engine moved to their own repository,
  [norrlog-engine](https://github.com/hammackj/norrlog-engine).**
  `norrlog-core`, `norrlog-api` and `norrlog-engine` left this repository
  with their history, and Norrlog now takes them from there, like any
  other program reading EverQuest logs would. `norrlog-report` and
  `norrlog-coverage` went with them. Nothing read from a log changes; the
  first start reads the whole log once.

- **The pre-rename environment variables are gone.** `EQLPARSER_GAME_DIR`,
  `EQLPARSER_EQDB`, `EQLPARSER_DAEMON` and `EQL_SHOTS_DIR` were honoured
  for one release after the rename; two have shipped since. Use the
  `NORRLOG_*` names.

- **The engine is its own crate, `norrlog-engine`.** Everything that
  turns a log into fights, experience, loot, buffs, tasks and the rest
  moved out of the daemon, so other programs can read EverQuest logs with
  the same engine. The daemon now uses it like any other caller, and
  passes in its config directory for the hand-made settings (buff marks,
  actor classes and marks, class modules, task and sky-quest definitions,
  questline ticks) instead of the engine finding it on its own. Nothing
  read from a log changes; the first start reads the whole log once.
- **A task step mid-fight can end the fight.** When "Your task … has
  been updated" lands while something is still standing, and the next
  creature hit is a new one with nothing from before touched again, the
  fight ends at the task line and the new creature starts the next one.
  A scripted boss that locks as an add takes over (Scorn in Queen of
  Thorns) now reads as two fights instead of one that ran on for the
  add's minute. Over four days of a log it changed that fight and no
  other.
- **A boss that never dies still names the fight.** A fight was titled
  after the toughest creature that died, so a scripted boss that leaves
  or changes form instead (Scorn in Queen of Thorns) lost the title to an
  add. What you hit hardest now leads when it took more than anything
  that died, and the kills count as "+N more".
- **The collector no longer keeps NPC locations.** It reads items,
  recipes, tasks and zones only; the Collector tab's NPC locations tile
  is gone, and `/api/collect` drops `npcs` and `npc_zones`. Records
  already in the store are left to be deleted by hand.
- **Startup reads only what is new.** The daemon checkpoints what it has
  read of the followed log (after the first read, then every 10 minutes
  while following) and the next start loads it and reads on from there:
  a 12-million-line log that took 100 s to start on now loads in under a
  second. A checkpoint is used only by a build with the same engine (a
  fingerprint of the parser and engine code, so a build that changes only
  the app, the server or the collector keeps it), for the same log grown (not rotated, cut or rewritten), and with the same spell
  files and marks, classes, modules and quest settings; otherwise the log
  is read whole as before and a new one is written. They live in
  `checkpoints/` in the data directory, about 12 MB each, and are safe to
  delete. A read limited by `--since` neither uses nor writes one.
- Lists that tied used to come out in a different order from one start
  to the next (zones in a level's experience, AA purchases, the best
  zones and creatures, the meter's rows, avoided and stopped swings);
  ties now sort by name.
- **Settings opens from File → Settings…** in the header instead of the
  tab bar, and is split into sections: General, Display, Overlay, Classes,
  Export and Daemon log. Close goes back to the tab it was opened from.
- **An Achievements tab**, beside the Quest Tracker, from `/outputfile achievements`:
  every heading with counts, quick filters (Events, Hunter, Hero's Journey,
  Slayer and more) and a search. A named killed since the dump ticks its
  Hunter line from the log.
- **Quest lines:** the Cloak of Fortune's Fool, the Mask of the Vortex and the
  Earring of Rallos Zek.
- **Live EverQuest items come from eqdb.hammackj.com**, as Legends items come
  from eqldb: item cards show its stats, sources, vendors and uses.
- **Experience** drops the AA earned box and the explanatory notes; the
  experience-potion card and figures show for Legends only, since live
  EverQuest has no Bottle of Alternate Adventure and awards several points at
  a time anyway. The Detected classes note on Character is gone too.
- **The Procs tab is gone.**
- **Build numbers.** A build between releases reports 0.X.N, where N counts
  the commits since 0.X was set, so two local builds can be told apart (the
  header shows the daemon's). Releases stay exactly 0.X.0. An app started
  against an older build's daemon restarts it, as it already did for an
  older release.
- **Collector tab** (`collect` builds only). What the daemon reads from the
  game's traffic: whether the helper is running and why not, the two
  switches (keep what is read; record the traffic), what the store holds
  and how much no site has taken yet, and the items, recipes and tasks
  read this session, either only the new ones or everything, items with
  their icons. The tab is hidden unless the daemon says it collects. A list
  longer than it draws says it shows the newest 60 of how many, and the
  status reads "Reading the game's traffic" once anything has arrived.
- **The standalone collector app is retired.** Norrlog's Collector tab and
  norrlogd do its job; `packaging/install-sniffer.sh` moved here and
  installs the capture helper where it always went. The tray's "Open the
  collector" is gone, and the daemon's help and messages no longer say a
  collector reads screenshots or sends bundles.
- **Packet collection in the daemon** (`collect` builds only). The live
  packet reader moved from the collector app into norrlogd: it runs the
  norrlog-sniff helper, reads items, recipes, tasks and NPC locations as
  they arrive, and with the switches on keeps them in the collector's store
  and records captures, in the same places as before. `GET /api/collect`
  shows it, `PUT /api/collect/settings` sets the switches, `/api/events`
  says `collect_changed`, and the hello says `collect: true`. While the game
  is sending, the daemon stays up with no window open. A packet that fails
  to decode is skipped and logged once.
- **Packet collection crates.** norrlog-wire (EverQuest's session layer and
  its item, recipe, task and spawn decoders) and norrlog-store (what was
  collected, kept until it is pushed) moved here from norrlog-collector.
  The daemon links them behind a `collect` feature that releases leave off;
  `packaging/build-local.sh` builds with it.
- **Assassinates.** A rogue's backstabs that assassinate are counted with
  their damage: on the rogue panel's Backstab line ("3 assassinates,
  12.1M") and as a Finishers line under a fight's crit table. A ranger's
  Headshot and a berserker's Decapitate are counted the same way. They no
  longer appear among the extra attacks.
- **Bard and shaman epics on every class panel.** A From others row shows
  Spirit of Vesagran and Prophet's Gift of the Ruchu while they are on you,
  with time left and who cast them, and once they wear off when that caster
  can click again (a 3-minute recast). Classes without a module of their own
  get the row alone, once an epic has been seen.
- **This session on the Encounters tab:** a row at the head of the fight
  list opens every fight since the session began as one, with the same
  meters, ability breakdowns, healing, damage taken, creatures, deaths and
  loot as a single fight. Its time is time in combat, and every rate is per
  second of combat; the Dashboard's Session meter now rates the ability
  breakdown that way too.
- **Rogue class panel:** the alliance (Poisonous Alliance through Poisonous
  Pact, timer 21) is timed as one row.
- **Fixed:** quest lines missed items the game hands over rather than drops
  (the Cloak of Fortune's coat and note) and items shared out by advanced
  loot ("3 ... were given to you"). The Cloak of Fortune's opening hails now
  tick from the task being assigned, and each Trials prayer from the recipe
  it teaches. Corrected against EQResource: the Coat (not Cloak) of Creeping
  Clover, Fossilized Kismet Imbued Silk, and the Crimson Cleaning Cloth's
  recipe.
- **Fixed:** the Loot tab's item list had no scroll bar.
- **Fixed:** with its tray icon showing, the daemon stopped answering while it
  read the log the first time, so the app said it was not answering instead
  of showing the read's progress.

## 0.2.0 (2026-11-30)

- **Coin.** A Coin section on the Loot tab: plat per hour this session, the
  last hour, and a running total kept across every log, split into corpse coin
  (a group's split included), auto-sold, merchant sales and spending, with
  coin by day and the zones that paid best.
- **Quest lines** (live EverQuest only). The Artisan's Prize with every
  sub-quest, the Earring of the Solstice, Planes of Power progression, Aid
  Grimel, Eron's Jewelry, the fishing helpers and the Adventurer's Stone,
  ticked from your log and from `/outputfile` inventory, recipe and
  achievement dumps, trophies on the keyring included. A **Quest items here**
  overlay panel lists what the zone you are in can give.
- **Class panels.** Monk, Bard, Rogue and Shaman presets on the Dashboard and a
  Class panel on both overlays: disciplines and AAs as timer rows, with reuse
  timers from the spell file and buff durations learned from what you see.
- **The meter** shows players, mercenaries and pets, detected and markable
  (right-click on the Dashboard to mark someone's class or a mercenary's job),
  ranks them, and exports as text or a picture. Copy image works on Wayland.
- **Alerts** import EQLogParser triggers, keep the folders they were imported
  in, and chime when there is no voice to speak a spoken alert.
- **Starting up.** The app shows how far the first read of the log has got,
  and keeps showing it while the overlay and other clients are asking; a
  second client waits for that read instead of giving up, and a long read no
  longer trips the idle exit.
- A monk's stance change no longer splits a fight as though it were a zone.
- Menus draw their ticks and arrows.
- Windows releases are ready for signing through the SignPath Foundation, and
  the AppImage gets a checksum file like the other downloads.

## 0.1.0 (2026-11-16)

The first public release. Norrlog was developed privately as eqlparser before
this; this is the first version built for others to install.

- **Two games.** EverQuest and EverQuest Legends, each with its own install,
  logs and history, switched in Settings.
- **Fights.** Every fight found automatically, with damage, DPS, healing, damage
  taken, crits and a per-ability breakdown for you, your group, your pets and
  the creatures you fought. Search, filter and export (`.md`, `.csv`).
- **Live meters** for the current fight, the session and the zone, and an
  **OBS overlay** served by the daemon, with floating combat text, buff timers,
  alert banners and countdowns.
- **Buff timers** from the game's own spell file.
- **Loot and drops**, taken or left on the corpse, with the kills behind every
  count.
- **Experience** per class and zone, alternate advancement, a calibration for
  the bar's exact percentage, and kills left to the next level.
- **Tradeskills, foraging, a bestiary, tells, log search**, and a **Quest
  Tracker** with Plane of Sky progress (EverQuest Legends).
- **Alerts** built from any log line: sound, speech, overlay banners and
  countdowns. GINA triggers import from `.gtp` or XML, and export as `.gtp`.
- **Updates.** Installed copies (AppImage, Windows installer, macOS app) offer a
  newer release on launch and install it only when you choose to, and only if
  it is signed with the release key.
- Linux AppImage; Windows installer and portable zip; macOS (Apple Silicon)
  disk image. Windows and macOS are experimental.
