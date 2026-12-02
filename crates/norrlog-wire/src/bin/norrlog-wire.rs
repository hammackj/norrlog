//! norrlog-wire: EverQuest items out of a packet capture.
//!
//!     norrlog-wire flows <capture> [--all]               how the decode went, per conversation
//!     norrlog-wire items <capture> [--json FILE] [--check] [--all]
//!     norrlog-wire recipes <capture> [--json FILE]       tradeskill recipes the server listed
//!     norrlog-wire tasks <capture> [--json FILE]         tasks in the journal, with their steps
//!     norrlog-wire npcs  <capture> [--json FILE]         where NPCs stand, zone by zone
//!     norrlog-wire replay <capture>                      play a capture as norrlog-sniff would
//!     norrlog-wire trim  <capture> <out.pcap>            only the game's conversations, as the collector records
//!     norrlog-wire grep  <capture> <text> [--hex]        where decoded packets mention text
//!     norrlog-wire dump  <capture> <dir>                 each decoded packet to a file
//!     norrlog-wire walk  <capture> <item id>             one item, field by field, with offsets
//!     norrlog-wire collect <capture>... [--game eq] [--db FILE]   keep items, recipes and tasks, to push later
//!     norrlog-wire stored [--pending] [--json FILE] [--db FILE]  what has been kept
//!     norrlog-wire pushed <FILE> [--db FILE]             mark the versions a site took as pushed
//!
//! `pushed` reads a JSON array of `{kind, game, key, hash}` (rows written by
//! `stored --json` have these fields) and marks each as pushed, if the
//! record still has that hash: one that changed since it was taken stays
//! pending. The collector's "Only new" then leaves them out.
//!
//! `replay` writes a capture to stdout in norrlog-sniff's frames, at its
//! recorded pace, so the collector's live reader can be tried without the
//! game: point `NORRLOG_SNIFF` at a script that runs it.
//!
//!     norrlog-wire reread [--db FILE]                    read kept tasks and recipes again from their raw copies
//!
//! `collect`, `stored` and `reread` use the collector's local store
//! (`~/.local/share/norrlog-collector/collected.sqlite`, or `$NORRLOG_COLLECTED`).
//!
//! `--check` asks eqdb (`EQDB_URL`, default https://eqdb.hammackj.com) about
//! every item and reports where the capture and the site disagree, one
//! request per 200 ms (`EQDB_PACE_MS`). `--all`
//! lists repeats of an item too, not only its first sighting.
//!
//! Capture with, for example, `sudo tcpdump -i any -w tmp/eq.pcap udp`,
//! started before logging in so each session's key is in the file.

use anyhow::{bail, Context, Result};
use norrlog_store::{Record, Store};
use norrlog_wire::capture;
use norrlog_wire::item::{self, Item};
use norrlog_wire::recipe;
use norrlog_wire::slug::slug;
use norrlog_wire::spawn;
use norrlog_wire::stream::{AppPacket, Decoder};
use norrlog_wire::task;
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage:
  norrlog-wire flows <capture> [--all]
  norrlog-wire items <capture> [--json FILE] [--check] [--all]
  norrlog-wire recipes <capture> [--json FILE]
  norrlog-wire tasks <capture> [--json FILE]
  norrlog-wire npcs  <capture> [--json FILE]
  norrlog-wire replay <capture>
  norrlog-wire trim  <capture> <out.pcap>
  norrlog-wire grep  <capture> <text> [--hex]
  norrlog-wire dump  <capture> <dir>
  norrlog-wire walk  <capture> <item id>
  norrlog-wire collect <capture>... [--game eq|eql] [--kinds task,zone,...] [--only-new] [--db FILE]
  norrlog-wire stored [--pending] [--json FILE] [--db FILE]
  norrlog-wire pushed <FILE> [--db FILE]
  norrlog-wire reread [--db FILE]";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("collect") => return collect(&args[1..]),
        Some("stored") => return stored(&args[1..]),
        Some("reread") => return reread(&args[1..]),
        Some("pushed") => return pushed(&args[1..]),
        _ => {}
    }
    let (Some(cmd), Some(path)) = (args.first(), args.get(1)) else {
        bail!("{USAGE}");
    };
    let rest = &args[2..];
    let path = Path::new(path);
    match cmd.as_str() {
        "flows" => flows(path, rest.iter().any(|a| a == "--all")),
        "items" => items(path, rest),
        "replay" => replay(path),
        "recipes" => recipes(
            path,
            rest.iter()
                .position(|a| a == "--json")
                .and_then(|i| rest.get(i + 1)),
        ),
        "tasks" => tasks(
            path,
            rest.iter()
                .position(|a| a == "--json")
                .and_then(|i| rest.get(i + 1)),
        ),
        "npcs" => npcs(
            path,
            rest.iter()
                .position(|a| a == "--json")
                .and_then(|i| rest.get(i + 1)),
        ),
        "trim" => trim(path, Path::new(rest.first().context(USAGE)?)),
        "grep" => grep(
            path,
            rest.first().context(USAGE)?,
            rest.iter().any(|a| a == "--hex"),
        ),
        "dump" => dump(path, Path::new(rest.first().context(USAGE)?)),
        "walk" => walk(
            path,
            rest.first().context(USAGE)?.parse().context("an item id")?,
        ),
        _ => bail!("{USAGE}"),
    }
}

/// The recipes in a capture, one line each, by container and trivial.
fn recipes(path: &Path, json: Option<&String>) -> Result<()> {
    let (packets, _, _) = decode(path)?;
    let mut by_id = BTreeMap::new();
    let mut parts = BTreeMap::new();
    for p in &packets {
        if let Some(r) = recipe::parse(&p.body) {
            by_id.entry(r.id).or_insert(r);
        } else if let Some(found) = recipe::parse_parts(&p.body) {
            parts.insert(found.recipe, found.parts);
        }
    }
    for (id, r) in by_id.iter_mut() {
        if let Some(p) = parts.get(id) {
            r.parts = p.clone();
        }
    }
    let mut list: Vec<_> = by_id.into_values().collect();
    list.sort_by(|a, b| {
        (a.container_type, a.trivial, &a.name).cmp(&(b.container_type, b.trivial, &b.name))
    });
    if let Some(file) = json {
        std::fs::write(file, serde_json::to_string_pretty(&list)?)?;
        println!("wrote {} recipe(s) to {file}", list.len());
        return Ok(());
    }
    for r in &list {
        let skill = r
            .skill
            .map(str::to_string)
            .unwrap_or_else(|| format!("container {}", r.container_type));
        println!(
            "{:>7}  {:<12} trivial {:>3}  {:>2} components  {}",
            r.id, skill, r.trivial, r.components, r.name
        );
        if !r.parts.is_empty() {
            let parts: Vec<String> = r
                .parts
                .iter()
                .map(|p| format!("{} × {}", p.count, p.name))
                .collect();
            println!("{:>7}  {}", "", parts.join(", "));
        }
    }
    let known = list.iter().filter(|r| !r.parts.is_empty()).count();
    println!("{} recipe(s), {known} with their components", list.len());
    Ok(())
}

/// The NPCs in a capture, as they stood when they spawned, each in the
/// zone its session's zone-in named; players and what they own left out.
fn npcs_in(packets: &[AppPacket]) -> Vec<(spawn::Npc, f64)> {
    let mut placer = spawn::Placer::default();
    packets.iter().flat_map(|p| placer.feed(p)).collect()
}

fn npcs(path: &Path, json: Option<&String>) -> Result<()> {
    let (packets, _, _) = decode(path)?;
    let mut by_key = BTreeMap::new();
    for (n, _) in npcs_in(&packets) {
        by_key.insert(n.key(), n);
    }
    let list: Vec<_> = by_key.into_values().collect();
    if let Some(file) = json {
        std::fs::write(file, serde_json::to_string_pretty(&list)?)?;
        println!("wrote {} NPC location(s) to {file}", list.len());
        return Ok(());
    }
    let mut zones = BTreeMap::new();
    for n in &list {
        *zones.entry((n.zone.clone(), n.zone_id)).or_insert(0) += 1;
        println!(
            "{:<18} {:>9.2} {:>9.2} {:>8.2} {:>4}  L{:<3} c{:<3} {}{}",
            n.zone,
            n.x,
            n.y,
            n.z,
            n.heading,
            n.level,
            n.class,
            n.name,
            if n.title.is_empty() {
                String::new()
            } else {
                format!(" <{}>", n.title)
            },
        );
    }
    for ((z, id), c) in zones {
        println!("{z} ({id}): {c} NPC location(s)");
    }
    Ok(())
}

/// The tasks in a capture, each with its steps.
fn tasks(path: &Path, json: Option<&String>) -> Result<()> {
    let (packets, _, _) = decode(path)?;
    let mut building = BTreeMap::new();
    for p in &packets {
        task::feed(&mut building, &p.body);
    }
    let list: Vec<task::Task> = building
        .values()
        .filter_map(|b| b.task().map(|(t, _)| t))
        .collect();
    if let Some(file) = json {
        std::fs::write(file, serde_json::to_string_pretty(&list)?)?;
        println!("wrote {} task(s) to {file}", list.len());
        return Ok(());
    }
    for t in &list {
        let levels = match (t.min_level, t.max_level) {
            (Some(lo), Some(hi)) => format!("levels {lo}-{hi}"),
            _ => "levels ?".into(),
        };
        let coin = t
            .coin
            .map(|c| format!("{:.2}pp", c as f64 / 1000.0))
            .unwrap_or_else(|| "?".into());
        println!("{:>7}  {}  ({levels}, {coin})", t.id, t.title);
        for s in &t.steps {
            let what = match s.kind {
                None => "(not reached)".to_string(),
                Some(k) => {
                    let name = s
                        .kind_name
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("type {k}"));
                    let object = [s.target.as_str(), s.item.as_str()]
                        .into_iter()
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                        .join(" / ");
                    let zones = s
                        .zones
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    format!(
                        "{name} {} {object}{}",
                        s.count,
                        if zones.is_empty() {
                            String::new()
                        } else {
                            format!(" in zone {zones}")
                        }
                    )
                }
            };
            let text: String = s.text.chars().take(70).collect();
            println!("{:>7}  {:>3}. {what}  {text}", "", s.index + 1);
        }
    }
    let unseen = building
        .values()
        .filter(|b| b.description.is_none())
        .count();
    println!(
        "{} task(s){}",
        list.len(),
        if unseen > 0 {
            format!(", and steps of {unseen} whose description was not seen")
        } else {
            String::new()
        }
    );
    Ok(())
}

/// A capture, as norrlog-sniff would have sent it live: each datagram
/// re-wrapped in an IPv4/UDP header, at the pace it was recorded (gaps over
/// a second are cut to one, so a long idle stretch does not stall a test).
fn replay(path: &Path) -> Result<()> {
    use std::io::Write;
    let (datagrams, _) = capture::read(path)?;
    let mut out = std::io::stdout().lock();
    let mut prev: Option<f64> = None;
    for d in &datagrams {
        if let Some(p) = prev {
            let gap = (d.ts - p).clamp(0.0, 1.0);
            if gap > 0.0005 {
                std::thread::sleep(std::time::Duration::from_secs_f64(gap));
            }
        }
        prev = Some(d.ts);
        let ip = capture::to_ip(d);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs_f64();
        if norrlog_wire::live::write_frame(&mut out, now, &ip)
            .and_then(|_| out.flush())
            .is_err()
        {
            return Ok(()); // the reader went away
        }
    }
    Ok(())
}

/// A capture cut down to the game's conversations, as the collector records
/// them (`norrlog_wire::record`): a smaller file without the machine's
/// other traffic.
fn trim(path: &Path, out: &Path) -> Result<()> {
    use norrlog_wire::record::{self, Recorder};
    use norrlog_wire::stream::Flow;
    let (datagrams, _) = capture::read(path)?;
    // First pass: which conversations carried something the collector reads.
    let mut dec = Decoder::new();
    let mut packets = Vec::new();
    let mut carried = std::collections::HashSet::new();
    for d in &datagrams {
        dec.feed(d, &mut packets);
        for p in packets.drain(..) {
            if record::carries(&p.body) {
                carried.insert(p.flow.min(p.flow.reverse()));
            }
        }
    }
    let mut dec = Decoder::new();
    let file = std::io::BufWriter::new(
        std::fs::File::create(out).with_context(|| format!("creating {}", out.display()))?,
    );
    let mut r = Recorder::new(file)?;
    for d in &datagrams {
        dec.feed(d, &mut packets);
        packets.clear();
        let f = Flow {
            src: d.src,
            dst: d.dst,
        };
        let game = carried.contains(&f.min(f.reverse())) || record::keyed_and_decoding(&dec, f);
        r.offer(d, &capture::to_ip(d), game)?;
    }
    r.flush()?;
    println!(
        "{}: {} of {} datagrams, {} conversation(s), {} bytes",
        out.display(),
        r.written,
        datagrams.len(),
        r.conversations(),
        r.bytes
    );
    Ok(())
}

/// The store: `--db FILE`, else the collector's default.
fn open_store(db: Option<PathBuf>) -> Result<(Store, PathBuf)> {
    let path = db
        .or_else(Store::default_path)
        .context("no home directory to keep the store in; pass --db FILE")?;
    Ok((Store::open(&path)?, path))
}

/// Decode captures and keep every item found, for pushing later.
fn collect(args: &[String]) -> Result<()> {
    let (mut game, mut db, mut captures) = ("eq".to_string(), None, Vec::new());
    let mut kinds: Option<Vec<String>> = None;
    let mut only_new = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--only-new" => only_new = true,
            "--kinds" => {
                kinds = Some(
                    it.next()
                        .context("--kinds needs a list, e.g. task,zone")?
                        .split(',')
                        .map(str::to_string)
                        .collect(),
                )
            }
            "--game" => game = it.next().context("--game needs eq or eql")?.clone(),
            "--db" => db = Some(PathBuf::from(it.next().context("--db needs a file")?)),
            _ if a.starts_with("--") => bail!("unknown option {a}\n{USAGE}"),
            _ => captures.push(PathBuf::from(a)),
        }
    }
    if !matches!(game.as_str(), "eq" | "eql") {
        bail!("--game is eq (EverQuest) or eql (EverQuest Legends), not {game:?}");
    }
    if captures.is_empty() {
        bail!("collect needs at least one capture\n{USAGE}");
    }
    let (mut store, path) = open_store(db)?;
    for capture in &captures {
        let (packets, _, _) = decode(capture)?;
        let game = game.as_str();
        // Items, recipes and tasks only. A capture also holds guild rosters,
        // messages of the day and other players' names; none of that is
        // collected.
        let mut records: Vec<Record> = Vec::new();
        let layout = if game == "eql" {
            norrlog_wire::fields::Layout::Legends
        } else {
            norrlog_wire::fields::Layout::Eq
        };
        // Components arrive in a message of their own; attached to their
        // recipe's records once the whole capture is read.
        let mut parts = BTreeMap::new();
        for p in &packets {
            if let Some(found) = recipe::parse_parts(&p.body) {
                parts.insert(found.recipe, found.parts);
            }
        }
        // A task's steps come in messages of their own, too.
        let mut tasks = BTreeMap::new();
        let mut task_seen = BTreeMap::new();
        for p in &packets {
            if let Some(fed) = task::feed(&mut tasks, &p.body) {
                task_seen.insert(fed.task, p.ts);
            }
        }
        // Tasks are read the way EverQuest sends them; Legends' have not
        // been seen, so none are kept for it yet.
        if game != "eq" {
            tasks.clear();
        }
        // NPCs and zones, like tasks, read as EverQuest sends them.
        if game == "eq" {
            for p in &packets {
                if let Some(z) = spawn::parse_zone(&p.body) {
                    records.push(Record {
                        kind: "zone".into(),
                        game: game.to_string(),
                        key: z.id.to_string(),
                        name: z.short.clone(),
                        data: serde_json::to_value(&z)?,
                        raw: Some(p.body.clone()),
                        layout: spawn::ZONE_LAYOUT.into(),
                        complete: true,
                        seen_at: p.ts as i64,
                    });
                }
            }
            for (n, ts) in npcs_in(&packets) {
                records.push(Record {
                    kind: "npc".into(),
                    game: game.to_string(),
                    key: n.key(),
                    name: n.name.clone(),
                    data: serde_json::to_value(&n)?,
                    raw: None,
                    layout: spawn::LAYOUT.into(),
                    complete: true,
                    seen_at: ts as i64,
                });
            }
        }
        for (id, b) in &tasks {
            if let Some((t, raw)) = b.task() {
                records.push(Record {
                    kind: "task".into(),
                    game: game.to_string(),
                    key: id.to_string(),
                    name: t.title.clone(),
                    data: serde_json::to_value(&t)?,
                    raw: Some(raw),
                    layout: task::LAYOUT.into(),
                    complete: true,
                    seen_at: task_seen[id] as i64,
                });
            }
        }
        for p in &packets {
            if task::parse_description(&p.body).is_some() || task::parse_step(&p.body).is_some() {
                continue;
            }
            if let Some(mut r) = recipe::parse(&p.body) {
                if let Some(found) = parts.get(&r.id) {
                    r.parts = found.clone();
                }
                records.push(Record {
                    kind: "recipe".into(),
                    game: game.to_string(),
                    key: r.id.to_string(),
                    name: r.name.clone(),
                    data: serde_json::to_value(&r)?,
                    raw: Some(p.body.clone()),
                    layout: recipe::LAYOUT.into(),
                    complete: true,
                    seen_at: p.ts as i64,
                });
                continue;
            }
            records.extend(item::find_as(&p.body, layout).into_iter().map(|i| Record {
                kind: "item".into(),
                game: game.to_string(),
                key: i.id().to_string(),
                name: i.name().to_string(),
                data: serde_json::to_value(i.named()).unwrap_or(Json::Null),
                raw: Some(p.body[i.start..i.end].to_vec()),
                layout: i.layout.name().into(),
                complete: i.complete,
                seen_at: p.ts as i64,
            }));
        }
        if let Some(k) = &kinds {
            records.retain(|r| k.contains(&r.kind));
        }
        // Already kept: its sightings were counted when it was seen.
        if only_new {
            let have = store.keys(game)?;
            records.retain(|r| !have.contains(&(r.kind.clone(), r.key.clone())));
        }
        let t = store.put_all(&records)?;
        println!(
            "{}: {} sightings: {} new, {} changed, {} unchanged, {} cut off (complete copy kept)",
            capture.display(),
            records.len(),
            t.new,
            t.changed,
            t.same,
            t.kept_complete
        );
    }
    print_counts(&store, &path)
}

fn print_counts(store: &Store, path: &Path) -> Result<()> {
    println!("\nstore {}:", path.display());
    for c in store.counts()? {
        println!(
            "  {:<6} {:<4} {:>7} records, {:>7} pending, {:>5} earlier versions",
            c.kind, c.game, c.records, c.pending, c.revisions
        );
    }
    Ok(())
}

/// Read kept records again from their raw copies with this build's
/// layouts, so a fix or a new field reaches what was collected before it.
/// Tasks, whose raw copy is every message they were built from, and
/// recipes, whose raw copy is the listing (their components, which come in
/// a message of their own, are kept as they were).
fn reread(args: &[String]) -> Result<()> {
    let mut db = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = Some(PathBuf::from(it.next().context("--db needs a file")?)),
            _ => bail!("unknown option {a}\n{USAGE}"),
        }
    }
    let (mut store, path) = open_store(db)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let (mut changed, mut same, mut unreadable) = (0, 0, 0);
    for r in store.all(Some("task"))? {
        let Some(raw) = store.raw(&r.kind, &r.game, &r.key)? else {
            unreadable += 1;
            continue;
        };
        let mut building = BTreeMap::new();
        let mut at = 0;
        while at + 4 <= raw.len() {
            let n = u32::from_le_bytes(raw[at..at + 4].try_into()?) as usize;
            let Some(m) = raw.get(at + 4..at + 4 + n) else {
                break;
            };
            task::feed(&mut building, m);
            at += 4 + n;
        }
        let Some((t, raw)) = building.values().next().and_then(task::Building::task) else {
            unreadable += 1;
            continue;
        };
        let rec = Record {
            kind: r.kind.clone(),
            game: r.game.clone(),
            key: r.key.clone(),
            name: t.title.clone(),
            data: serde_json::to_value(&t)?,
            raw: Some(raw),
            layout: task::LAYOUT.into(),
            complete: true,
            seen_at: r.last_seen,
        };
        match store.reread(&rec, now)? {
            Some(norrlog_store::Outcome::Changed) => {
                changed += 1;
                println!("  changed: {} {}", r.key, t.title);
            }
            Some(_) => same += 1,
            None => unreadable += 1,
        }
    }
    println!("tasks reread: {changed} changed, {same} the same, {unreadable} unreadable");
    let (mut changed, mut same, mut unreadable) = (0, 0, 0);
    for r in store.all(Some("recipe"))? {
        let raw = store.raw(&r.kind, &r.game, &r.key)?;
        let Some(mut rec) = raw.as_deref().and_then(recipe::parse) else {
            unreadable += 1;
            continue;
        };
        rec.parts = serde_json::from_value(r.data.get("parts").cloned().unwrap_or(Json::Null))
            .unwrap_or_default();
        let new = Record {
            kind: r.kind.clone(),
            game: r.game.clone(),
            key: r.key.clone(),
            name: rec.name.clone(),
            data: serde_json::to_value(&rec)?,
            raw,
            layout: recipe::LAYOUT.into(),
            complete: true,
            seen_at: r.last_seen,
        };
        match store.reread(&new, now)? {
            Some(norrlog_store::Outcome::Changed) => changed += 1,
            Some(_) => same += 1,
            None => unreadable += 1,
        }
    }
    println!("recipes reread: {changed} changed, {same} the same, {unreadable} unreadable");
    print_counts(&store, &path)
}

/// What the store holds.
/// Mark as pushed the versions listed in a file, as a site that took them
/// writes it.
fn pushed(args: &[String]) -> Result<()> {
    let (mut file, mut db) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = Some(PathBuf::from(it.next().context("--db needs a file")?)),
            f if file.is_none() && !f.starts_with("--") => file = Some(PathBuf::from(f)),
            _ => bail!("unknown option {a}\n{USAGE}"),
        }
    }
    let file = file.context(USAGE)?;
    let took: Vec<norrlog_store::Pushed> = serde_json::from_slice(&std::fs::read(&file)?)
        .with_context(|| {
            format!(
                "{}: a JSON array of {{kind, game, key, hash}}",
                file.display()
            )
        })?;
    let (mut store, path) = open_store(db)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64;
    let marked = store.mark(&took, now)?;
    println!(
        "marked {marked} of {} as pushed; {} changed since they were taken (or are not kept) and stay pending",
        took.len(),
        took.len() - marked
    );
    print_counts(&store, &path)
}

fn stored(args: &[String]) -> Result<()> {
    let (mut pending, mut json, mut db) = (false, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--pending" => pending = true,
            "--json" => json = Some(PathBuf::from(it.next().context("--json needs a file")?)),
            "--db" => db = Some(PathBuf::from(it.next().context("--db needs a file")?)),
            _ => bail!("unknown option {a}\n{USAGE}"),
        }
    }
    let (store, path) = open_store(db)?;
    let rows = if pending {
        store.pending(None)?
    } else {
        store.all(None)?
    };
    if let Some(file) = json {
        std::fs::write(&file, serde_json::to_string_pretty(&rows)?)?;
        println!("wrote {} record(s) to {}", rows.len(), file.display());
    } else {
        for r in &rows {
            let state = match (r.pushed_at, r.changed_since_push) {
                (None, _) => "pending",
                (Some(_), true) => "changed",
                (Some(_), false) => "pushed",
            };
            println!(
                "{:<5} {:<4} {:>8}  {:<44} seen {:>4}x  {:<8}{}",
                r.kind,
                r.game,
                r.key,
                r.name,
                r.seen,
                state,
                if r.complete { "" } else { " [cut off]" }
            );
        }
    }
    print_counts(&store, &path)
}

/// Read and decode a whole capture.
fn decode(path: &Path) -> Result<(Vec<AppPacket>, Decoder, capture::CaptureStats)> {
    let (datagrams, cstats) = capture::read(path)?;
    let mut dec = Decoder::new();
    let mut out = Vec::new();
    for d in &datagrams {
        dec.feed(d, &mut out);
    }
    Ok((out, dec, cstats))
}

/// `--all` lists every UDP conversation; otherwise only the game's: those
/// with a session key or with items in them. A capture of `udp` also holds
/// DNS, QUIC and the like, which decode to noise.
fn flows(path: &Path, all: bool) -> Result<()> {
    let (packets, dec, cstats) = decode(path)?;
    println!("capture: {}", serde_json::to_string(&cstats)?);
    println!("session layer: {}", serde_json::to_string(&dec.stats)?);
    let mut items: BTreeMap<_, usize> = BTreeMap::new();
    for p in &packets {
        *items.entry(p.flow).or_default() += item::find(&p.body).len();
    }
    println!();
    println!(
        "{:<45} {:>5} {:>8} {:>8} {:>10} {:>7} {:>6}",
        "flow", "keyed", "dgrams", "app", "app bytes", "pending", "items"
    );
    let mut hidden = 0;
    for (flow, info) in dec.flows() {
        let n = items.get(&flow).copied().unwrap_or(0);
        if !all && !info.keyed && n == 0 {
            hidden += 1;
            continue;
        }
        println!(
            "{:<45} {:>5} {:>8} {:>8} {:>10} {:>7} {:>6}",
            flow.to_string(),
            if info.keyed { "yes" } else { "no" },
            info.datagrams,
            info.app_packets,
            info.app_bytes,
            info.pending,
            n
        );
    }
    if hidden > 0 {
        println!("({hidden} other UDP conversation(s) hidden: no session key and no items; --all shows them)");
    }
    if dec.stats.sessions == 0 {
        println!("\nNo SessionResponse in the capture, so no CRC was checked. Start the capture before logging in or zoning.");
    }
    Ok(())
}

fn items(path: &Path, rest: &[String]) -> Result<()> {
    let mut json: Option<PathBuf> = None;
    let (mut check, mut all) = (false, false);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = Some(it.next().context("--json needs a file")?.into()),
            "--check" => check = true,
            "--all" => all = true,
            _ => bail!("unknown option {a}\n{USAGE}"),
        }
    }
    let (packets, _, _) = decode(path)?;
    // First sighting of each id, preferring a complete read.
    let mut seen: BTreeMap<u32, (Item, &AppPacket)> = BTreeMap::new();
    let mut sightings = Vec::new();
    for p in &packets {
        for item in item::find(&p.body) {
            if all {
                sightings.push((item.clone(), p));
            }
            match seen.get(&item.id()) {
                Some((old, _)) if old.complete || !item.complete => {}
                _ => {
                    seen.insert(item.id(), (item, p));
                }
            }
        }
    }
    if !all {
        sightings = seen.values().map(|(i, p)| (i.clone(), *p)).collect();
    }
    let site = check.then(Site::new).transpose()?;
    let mut tally = BTreeMap::<&str, usize>::new();
    let mut records = Vec::new();
    for (item, p) in &sightings {
        println!(
            "{:>7}  {:<40} op {:#06x}  {}{}",
            item.id(),
            item.name(),
            p.opcode,
            summary(item),
            if item.complete { "" } else { "  [cut off]" }
        );
        let mut rec = serde_json::json!({
            // The packet's number in `norrlog-wire dump`'s file names, and the
            // item's offset in it, for going back to the bytes.
            "packet": packets.iter().position(|q| std::ptr::eq(q, *p)),
            "start": item.start,
            "end": item.end,
            "opcode": format!("{:#06x}", p.opcode),
            "flow": p.flow.to_string(),
            "ts": p.ts,
            "complete": item.complete,
            "layout": item.layout.name(),
            "fields": item.named(),
        });
        if let Some(site) = &site {
            let verdict = site.compare(item);
            let label = verdict.label();
            *tally.entry(label).or_default() += 1;
            match &verdict {
                Verdict::Same => println!("         eqdb: same"),
                Verdict::Missing => println!("         eqdb: not on file"),
                Verdict::Shared(n, id) => println!(
                    "         eqdb: {n} items share this name; it shows id {id}, not checked"
                ),
                Verdict::Differs(d) => {
                    for line in d {
                        println!("         eqdb differs: {line}");
                    }
                }
                Verdict::Error(e) => println!("         eqdb: {e}"),
            }
            rec["eqdb"] = serde_json::json!({ "verdict": label, "detail": verdict.detail() });
        }
        records.push(rec);
    }
    println!("\n{} item(s), {} distinct", sightings.len(), seen.len());
    if check {
        println!(
            "eqdb: {}",
            tally
                .iter()
                .map(|(k, v)| format!("{k} {v}"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if let Some(file) = json {
        std::fs::write(&file, serde_json::to_string_pretty(&records)?)?;
        println!("wrote {}", file.display());
    }
    Ok(())
}

/// The stats worth a glance: the non-zero ones of eqdb's set.
fn summary(item: &Item) -> String {
    let mut parts = Vec::new();
    for (field, label) in STATS {
        if let Some(v) = item.int(field).filter(|v| *v != 0) {
            parts.push(format!("{label} {v}"));
        }
    }
    for (field, label) in [
        ("reqlevel", "req"),
        ("reclevel", "rec"),
        ("weight", "wt/10"),
        ("damage", "dmg"),
        ("delay", "dly"),
    ] {
        if let Some(v) = item.int(field).filter(|v| *v != 0) {
            parts.push(format!("{label} {v}"));
        }
    }
    parts.join(", ")
}

/// Item field and the label eqdb's `/api/item` gives the same stat.
const STATS: [(&str, &str); 20] = [
    ("ac", "AC"),
    ("hp", "HP"),
    ("mana", "Mana"),
    ("endurance", "Endurance"),
    ("astr", "STR"),
    ("asta", "STA"),
    ("aagi", "AGI"),
    ("adex", "DEX"),
    ("awis", "WIS"),
    ("aint", "INT"),
    ("acha", "CHA"),
    ("mr", "Magic"),
    ("fr", "Fire"),
    ("cr", "Cold"),
    ("dr", "Disease"),
    ("pr", "Poison"),
    ("svcorruption", "Corrupt"),
    ("attack", "Attack"),
    ("regen", "HP regen"),
    ("manaregen", "Mana regen"),
];

/// The heroic half of a stat, where the item layout has one.
fn heroic_field(label: &str) -> Option<&'static str> {
    Some(match label {
        "STR" => "heroic_str",
        "STA" => "heroic_sta",
        "AGI" => "heroic_agi",
        "DEX" => "heroic_dex",
        "WIS" => "heroic_wis",
        "INT" => "heroic_int",
        "CHA" => "heroic_cha",
        _ => return None,
    })
}

struct Site {
    base: String,
    http: reqwest::blocking::Client,
    /// Least time between requests. A capture is thousands of items, and
    /// sent back to back the site stops answering this machine for a while.
    pace: std::time::Duration,
    last: std::cell::Cell<Option<std::time::Instant>>,
}

enum Verdict {
    Same,
    Missing,
    Shared(u64, i64),
    Differs(Vec<String>),
    Error(String),
}

impl Verdict {
    fn label(&self) -> &'static str {
        match self {
            Verdict::Same => "same",
            Verdict::Missing => "not on file",
            Verdict::Shared(..) => "name shared",
            Verdict::Differs(_) => "differs",
            Verdict::Error(_) => "error",
        }
    }

    fn detail(&self) -> Json {
        match self {
            Verdict::Differs(d) => serde_json::json!(d),
            Verdict::Error(e) => serde_json::json!(e),
            Verdict::Shared(n, id) => serde_json::json!({ "sharing": n, "site_id": id }),
            _ => Json::Null,
        }
    }
}

impl Site {
    fn new() -> Result<Site> {
        let base = std::env::var("EQDB_URL")
            .ok()
            .map(|b| b.trim().trim_end_matches('/').to_string())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "https://eqdb.hammackj.com".into());
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("norrlog-wire/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(15))
            .build()?;
        let pace = std::env::var("EQDB_PACE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(200);
        Ok(Site {
            base,
            http,
            pace: std::time::Duration::from_millis(pace),
            last: std::cell::Cell::new(None),
        })
    }

    /// GET at no more than one request per `pace`. A connection that fails
    /// outright is retried after a wait that doubles, from 5 s to 60 s: the
    /// site refusing a burst is the usual cause, and more requests would
    /// only prolong it. A response of any status is returned as it came.
    fn get(&self, url: &str) -> reqwest::Result<reqwest::blocking::Response> {
        let mut wait = std::time::Duration::from_secs(5);
        loop {
            if let Some(last) = self.last.get() {
                let since = last.elapsed();
                if since < self.pace {
                    std::thread::sleep(self.pace - since);
                }
            }
            self.last.set(Some(std::time::Instant::now()));
            match self.http.get(url).send() {
                Err(e)
                    if (e.is_connect() || e.is_timeout())
                        && wait <= std::time::Duration::from_secs(60) =>
                {
                    eprintln!("eqdb not answering ({e}); waiting {}s", wait.as_secs());
                    std::thread::sleep(wait);
                    wait *= 2;
                }
                other => return other,
            }
        }
    }

    fn compare(&self, item: &Item) -> Verdict {
        let url = format!("{}/api/item/{}", self.base, slug(item.name()));
        let resp = match self.get(&url) {
            Ok(r) => r,
            Err(e) => return Verdict::Error(e.to_string()),
        };
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Verdict::Missing;
        }
        if !resp.status().is_success() {
            return Verdict::Error(format!("{url}: {}", resp.status()));
        }
        let body: Json = match resp.json() {
            Ok(b) => b,
            Err(e) => return Verdict::Error(e.to_string()),
        };
        let Some(s) = body.get("stats").filter(|s| !s.is_null()) else {
            // A page from logs alone: the name is known, its stats are not.
            return Verdict::Missing;
        };
        let site_id = s["id"].as_i64().unwrap_or(0);
        if site_id != item.id() as i64 {
            if let Some(n) = s["also_named"].as_u64() {
                return Verdict::Shared(n, site_id);
            }
        }
        let mut diffs = Vec::new();
        let mut cmp = |what: &str, ours: i64, theirs: i64| {
            if ours != theirs {
                diffs.push(format!("{what}: capture {ours}, site {theirs}"));
            }
        };
        cmp("id", item.id() as i64, site_id);
        cmp(
            "weight",
            item.int("weight").unwrap_or(0),
            s["weight"].as_i64().unwrap_or(0),
        );
        cmp(
            "req level",
            item.int("reqlevel").unwrap_or(0),
            s["req_level"].as_i64().unwrap_or(0),
        );
        cmp(
            "rec level",
            item.int("reclevel").unwrap_or(0),
            s["rec_level"].as_i64().unwrap_or(0),
        );
        let lines: BTreeMap<&str, &Json> = s["stats"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| Some((l["label"].as_str()?, l)))
            .collect();
        for (field, label) in STATS {
            let line = lines.get(label);
            cmp(
                label,
                item.int(field).unwrap_or(0),
                line.and_then(|l| l["value"].as_i64()).unwrap_or(0),
            );
            if let Some(h) = heroic_field(label) {
                cmp(
                    &format!("heroic {label}"),
                    item.int(h).unwrap_or(0),
                    line.and_then(|l| l["heroic"].as_i64()).unwrap_or(0),
                );
            }
        }
        let lore = s["lore"].as_str().unwrap_or("");
        if lore != item.text("lore") {
            diffs.push(format!(
                "lore: capture {:?}, site {:?}",
                item.text("lore"),
                lore
            ));
        }
        if diffs.is_empty() {
            Verdict::Same
        } else {
            Verdict::Differs(diffs)
        }
    }
}

/// With `hex`, each matching message is printed whole, in hex, once.
fn grep(path: &Path, text: &str, hex: bool) -> Result<()> {
    let (packets, _, _) = decode(path)?;
    let needle = text.to_lowercase().into_bytes();
    let mut hits = 0;
    for (n, p) in packets.iter().enumerate() {
        let hay: Vec<u8> = p.body.iter().map(u8::to_ascii_lowercase).collect();
        let mut from = 0;
        while let Some(off) = find(&hay[from..], &needle) {
            let at = from + off;
            let lo = at.saturating_sub(24);
            let hi = (at + needle.len() + 24).min(p.body.len());
            println!(
                "#{n:<6} {}  op {:#06x}  len {:<6} @{:<6} {}",
                p.flow,
                p.opcode,
                p.body.len(),
                at,
                show(&p.body[lo..hi])
            );
            hits += 1;
            from = at + 1;
        }
        if hex && from > 0 {
            for line in p.body.chunks(32) {
                println!(
                    "    {}",
                    line.iter().map(|b| format!("{b:02x}")).collect::<String>()
                );
            }
        }
    }
    println!("{hits} hit(s) in {} decoded packet(s)", packets.len());
    Ok(())
}

fn dump(path: &Path, dir: &Path) -> Result<()> {
    let (packets, _, _) = decode(path)?;
    std::fs::create_dir_all(dir)?;
    for (n, p) in packets.iter().enumerate() {
        let name = format!("{n:06}-{:04x}-{}.bin", p.opcode, p.flow.src.port());
        std::fs::write(dir.join(name), &p.body)?;
    }
    println!("wrote {} packet(s) to {}", packets.len(), dir.display());
    Ok(())
}

/// The first sighting of item `id`, every table entry with where it sat.
fn walk(path: &Path, id: u32) -> Result<()> {
    let (packets, _, _) = decode(path)?;
    for p in &packets {
        let Some(found) = item::find(&p.body).into_iter().find(|i| i.id() == id) else {
            continue;
        };
        println!(
            "{} op {:#06x}, packet length {}, item at {}",
            p.flow,
            p.opcode,
            p.body.len(),
            found.start
        );
        item::walk(
            &p.body,
            found.start,
            found.layout,
            |entry, at, bytes, value| {
                let (name, kind) = found.layout.table()[entry];
                let raw: String = bytes.iter().take(16).map(|b| format!("{b:02x} ")).collect();
                println!(
                    "{entry:>4} {at:>8} +{:<5} {:<8} {name:<20} {raw:<48} {value}",
                    at - found.start,
                    format!("{kind:?}")
                );
            },
        );
        let tail = &p.body[found.end.min(p.body.len())..];
        println!(
            "next bytes: {}",
            tail.iter()
                .take(64)
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" ")
        );
        return Ok(());
    }
    bail!("item {id} is not in the capture")
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn show(b: &[u8]) -> String {
    b.iter()
        .map(|&c| {
            if (0x20..0x7f).contains(&c) {
                c as char
            } else {
                '.'
            }
        })
        .collect()
}
