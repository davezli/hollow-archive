//! Checks a login recording against one game version's data files; used by the
//! `patch-check` skill. Exits 1 if any check fails.
//!
//! cargo run --release -p hollow-proto --example patch_check -- <recording> <region> [data dir]
//!
//! Without a data dir the files built into the crate are used.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use hollow_proto::decode::{FlagFields, MaterialFields};
use hollow_proto::export::{export, stat_key, ExportSettings, ZodDisc, ZodWEngine};
use hollow_proto::gamedata::{is_upgrade_material, material_name, GameData};
use hollow_proto::model::PlayerData;
use hollow_proto::pipeline::RawPipeline;
use hollow_proto::proto::datamine::Datamine;
use hollow_proto::proto::schema::Schema;
use hollow_proto::proto::wire::{self, Field};
use hollow_proto::{fixture, vendored, Event, Pipeline};

/// Easy to find in the in-game inventory. Item ids don't change between versions:
/// Dennies, Senior and Official Investigator Logs, Basic and Advanced Burn
/// Chips, Hamster Cage Pass, W-Engine Power Supply.
const SAMPLE_MATERIALS: [u32; 7] = [10, 300003, 300002, 100111, 100121, 100941, 301002];

fn value(item: &[Field], number: u32) -> u64 {
    item.iter()
        .find(|f| f.number == number)
        .and_then(Field::varint)
        .unwrap_or(0)
}

/// Print how each lock candidate is distributed. Lock can only be identified
/// when exactly one of them is set on a levelled item.
fn check_lock(label: &str, items: &[Vec<Field>], candidates: &[u32], level: u32, failures: &mut Vec<String>) {
    let mut on_levelled = 0;
    for &c in candidates {
        let set: Vec<_> = items.iter().filter(|i| value(i, c) != 0).collect();
        let levelled = set.iter().filter(|i| value(i, level) > 0).count();
        println!("  {label} field {c}: set on {}, {levelled} of them levelled", set.len());
        on_levelled += usize::from(levelled > 0);
    }
    if on_levelled != 1 {
        failures.push(format!(
            "{label} lock undetermined: {on_levelled} candidates are set on levelled items"
        ));
    }
}

fn describe_disc(d: &ZodDisc) -> String {
    let wearer = if d.location.is_empty() {
        "unequipped"
    } else {
        &d.location
    };
    format!(
        "{} slot {}, level {}, {} rank, main {}, {wearer}",
        d.set_key, d.slot_key, d.level, d.rarity, d.main_stat_key
    )
}

fn describe_engine(w: &ZodWEngine) -> String {
    let wearer = if w.location.is_empty() {
        "unequipped"
    } else {
        &w.location
    };
    format!("{}, level {}, {wearer}", w.key, w.level)
}

/// Up to two matches, levelled and equipped ones first since they're easiest to find in-game.
fn sample<T>(
    title: &str,
    items: &[T],
    keep: impl Fn(&T) -> bool,
    rank: impl Fn(&T) -> (u32, bool),
    show: fn(&T) -> String,
) {
    let mut found: Vec<&T> = items.iter().filter(|i| keep(i)).collect();
    found.sort_by_key(|i| std::cmp::Reverse(rank(i)));
    println!("  {title}:");
    for i in found.iter().take(2) {
        println!("    {}", show(i));
    }
    if found.is_empty() {
        println!("    (none)");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(recording), Some(region)) = (args.next(), args.next()) else {
        return Err("usage: patch_check <recording> <region> [data dir]".into());
    };
    let dir = args.next().map(PathBuf::from);
    let load = |name: &str, built_in: &str| match &dir {
        Some(d) => std::fs::read_to_string(d.join(name)),
        None => Ok(built_in.to_string()),
    };
    let dm = Datamine::from_json(&load("datamine.json", vendored::DATAMINE)?)?;
    let nap = load("nap.json", vendored::NAP)?;
    let gd = GameData::from_json(&load("nanoka.json", vendored::NANOKA)?)?;
    let manifest = load("manifest.json", vendored::MANIFEST)?;
    let seed = dm.region_seed(&region)?;
    let packets = fixture::read(Path::new(&recording))?;
    let mut failures = Vec::new();

    let manifest: String = manifest.split_whitespace().collect();
    println!("data files: {manifest} / names: {}", gd.version);
    let flags = FlagFields::from_schema(&dm, &Schema::from_json(&nap)?);
    println!("flag layout: {flags:?}");
    if flags.disc_shared.len() != 2 || flags.weapon_shared.len() != 2 {
        failures.push("expected two bools shared by discs and W-Engines (lock and \"new\")".into());
    }
    if flags.disc_trash == 0 {
        failures.push("expected exactly one discs-only bool (discard)".into());
    }

    let layout = MaterialFields::from_schema(&Schema::from_json(&nap)?);
    println!("material layout: {layout:?}");
    if layout.is_none() {
        failures.push("expected exactly one command shaped like the item inventory".into());
    }

    // The same decode the app runs.
    let mut pipeline = Pipeline::new(seed, dm.clone(), Schema::from_json(&nap)?);
    let mut data = PlayerData::default();
    let (mut delta, mut warnings) = (None, 0);
    let mut materials_late = false;
    for event in fixture::replay(&mut pipeline, &packets) {
        match event {
            Event::SessionEstablished { clock_delta } => delta = Some(clock_delta),
            Event::Agents(v) => data.agents.extend(v),
            Event::WEngines(v) => data.wengines.extend(v),
            Event::Discs(v) => data.discs.extend(v),
            Event::Materials(v) => {
                // The app stops once the other three are in.
                materials_late |= !data.agents.is_empty() && !data.wengines.is_empty() && !data.discs.is_empty();
                data.materials.extend(v);
            }
            Event::Warning(w) => {
                warnings += 1;
                if warnings <= 5 {
                    println!("warning: {w}");
                }
            }
            _ => {}
        }
    }
    println!(
        "session key offset: {delta:?} s, warnings: {warnings}, kcp gaps: {}",
        pipeline.stats().kcp_gaps
    );
    println!(
        "decoded: {} agents, {} W-Engines, {} discs, {} item stacks",
        data.agents.len(),
        data.wengines.len(),
        data.discs.len(),
        data.materials.len()
    );
    if delta.is_none() {
        failures.push("session key not derived".into());
    }
    if warnings > 0 {
        failures.push(format!("{warnings} decode warnings"));
    }
    if data.agents.is_empty() || data.wengines.is_empty() || data.discs.is_empty() {
        failures.push("inventory incomplete".into());
    }

    // A wrong command or swapped fields show up as repeated ids or no Dennies.
    let count_of = |id| data.materials.iter().find(|m| m.id == id).map(|m| m.count);
    let ids: HashSet<_> = data.materials.iter().map(|m| m.id).collect();
    if count_of(10).is_none() {
        failures.push("materials missing, or without Dennies (item 10)".into());
    }
    if ids.len() != data.materials.len() {
        failures.push("material ids repeat".into());
    }
    let unnamed: Vec<_> = ids
        .iter()
        .filter(|&&id| is_upgrade_material(id) && material_name(id).is_none())
        .collect();
    if !unnamed.is_empty() {
        failures.push(format!("upgrade materials missing from materials.json: {unnamed:?}"));
    }
    println!(
        "materials in the export: {}",
        ids.iter().filter(|&&id| material_name(id).is_some()).count()
    );
    if materials_late {
        failures.push("materials arrive after the other inventories, so the app would stop without them".into());
    }

    // Raw items, to see every lock candidate and not just the chosen one.
    let mut raw = RawPipeline::new(seed, dm.clone(), Schema::from_json(&nap)?);
    let (mut discs, mut engines) = (Vec::new(), Vec::new());
    for p in &packets {
        for (cmd, fields) in raw.feed_raw(&p.payload, p.direction, p.unix_secs()) {
            let (list, number) = if cmd == dm.cmd_get_equip_data_sc_rsp {
                (&mut discs, dm.equip_data.discs)
            } else if cmd == dm.cmd_get_weapon_data_sc_rsp {
                (&mut engines, dm.weapon_data.weapons)
            } else {
                continue;
            };
            list.extend(
                fields
                    .iter()
                    .filter(|f| f.number == number)
                    .filter_map(|f| f.bytes())
                    .filter_map(|b| wire::parse(b).ok()),
            );
        }
    }
    println!("lock candidates:");
    check_lock("disc", &discs, &flags.disc_shared, dm.disc_info.level, &mut failures);
    check_lock(
        "W-Engine",
        &engines,
        &flags.weapon_shared,
        dm.weapon_info.level,
        &mut failures,
    );

    // Check decoded items: the export silently drops agents and W-Engines it has no rarity for.
    let unknown_names = data.agents.iter().filter(|a| gd.agent_name(a.id).is_none()).count()
        + data.wengines.iter().filter(|w| gd.wengine_name(w.id).is_none()).count()
        + data.discs.iter().filter(|d| gd.set_name(d.set_id()).is_none()).count();
    let unknown_stats = data
        .discs
        .iter()
        .flat_map(|d| std::iter::once(&d.main_stat).chain(&d.sub_stats))
        .filter(|s| stat_key(s.key).is_none())
        .count();
    println!("items without a name: {unknown_names}, unknown disc stats: {unknown_stats}");
    if unknown_names > 0 {
        failures.push(format!("{unknown_names} items have no name in nanoka.json"));
    }
    if unknown_stats > 0 {
        failures.push(format!("{unknown_stats} disc stats are missing from stat_key"));
    }

    let zod = export(&data, &gd, &ExportSettings::default());
    let (discs, engines) = (zod.discs.unwrap_or_default(), zod.wengines.unwrap_or_default());
    let trash: Vec<_> = discs.iter().filter(|d| d.trash).collect();
    println!(
        "locked: {}/{} discs, {}/{} W-Engines; discards: {} ({} also locked, {} equipped)",
        discs.iter().filter(|d| d.lock).count(),
        discs.len(),
        engines.iter().filter(|w| w.lock).count(),
        engines.len(),
        trash.len(),
        trash.iter().filter(|d| d.lock).count(),
        trash.iter().filter(|d| !d.location.is_empty()).count()
    );

    println!("compare these in-game:");
    let disc_rank = |d: &ZodDisc| (d.level, !d.location.is_empty());
    let engine_rank = |w: &ZodWEngine| (w.level, !w.location.is_empty());
    sample("locked discs", &discs, |d| d.lock, disc_rank, describe_disc);
    sample("unlocked discs", &discs, |d| !d.lock, disc_rank, describe_disc);
    sample("discarded discs", &discs, |d| d.trash, disc_rank, describe_disc);
    sample("locked W-Engines", &engines, |w| w.lock, engine_rank, describe_engine);
    sample(
        "unlocked W-Engines",
        &engines,
        |w| !w.lock,
        engine_rank,
        describe_engine,
    );

    println!("  material counts:");
    for id in SAMPLE_MATERIALS {
        let count = count_of(id).map_or("none".into(), |c| c.to_string());
        println!("    {} [{id}]: {count}", material_name(id).unwrap_or("?"));
    }

    if failures.is_empty() {
        println!("PASS (lock, discard and material counts still need the in-game comparison)");
        Ok(())
    } else {
        for f in &failures {
            println!("FAIL: {f}");
        }
        std::process::exit(1);
    }
}
