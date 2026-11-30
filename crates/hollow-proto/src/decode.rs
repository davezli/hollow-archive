//! Field-number-driven decoding of the inventory responses.

use crate::model::*;
use crate::proto::datamine::Datamine;
use crate::proto::schema::{Schema, SchemaEntry};
use crate::proto::wire::{self, Field};

/// What a decoded command carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    Agents(Vec<Agent>),
    WEngines(Vec<WEngine>),
    Discs(Vec<DriveDisc>),
    Materials(Vec<Material>),
}

/// Where the lock / discard flags live. Upstream `datamine.json` doesn't map
/// them and their numbers move every patch, so they're found through the schema.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlagFields {
    /// Bools that discs and W-Engines share by name: "locked" and the "new" badge.
    pub disc_shared: Vec<u32>,
    pub weapon_shared: Vec<u32>,
    /// The one bool only discs have: the discard tag. 0 = unknown.
    pub disc_trash: u32,
}

impl FlagFields {
    /// Obfuscated names change between versions but match across messages
    /// within one `nap.json`.
    pub fn from_schema(dm: &Datamine, schema: &Schema) -> Self {
        let item = |cmd_id: u16, list_number: u32| -> Option<&SchemaEntry> {
            let list = schema.by_cmd(cmd_id)?.fields.iter().find(|f| f.number == list_number)?;
            schema.by_name(&list.type_name)
        };
        let (Some(disc), Some(weapon)) = (
            item(dm.cmd_get_equip_data_sc_rsp, dm.equip_data.discs),
            item(dm.cmd_get_weapon_data_sc_rsp, dm.weapon_data.weapons),
        ) else {
            return Self::default();
        };
        let mut flags = Self::default();
        let mut disc_only = Vec::new();
        for d in disc.fields.iter().filter(|f| f.type_name == "bool" && !f.repeated) {
            let twin = weapon
                .fields
                .iter()
                .find(|w| w.type_name == "bool" && !w.repeated && w.name == d.name);
            match twin {
                Some(w) => {
                    flags.disc_shared.push(d.number);
                    flags.weapon_shared.push(w.number);
                }
                None => disc_only.push(d.number),
            }
        }
        if let [trash] = disc_only[..] {
            flags.disc_trash = trash;
        }
        flags
    }
}

/// Where the item inventory lives. Upstream `datamine.json` doesn't map this
/// command at all, so it's found through the schema by its shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialFields {
    pub cmd_id: u16,
    pub list: u32,
    pub id: u32,
    pub count: u32,
}

impl MaterialFields {
    /// The item response is the command with at least two uint32-keyed maps and
    /// one list of messages made of exactly an int32 (the count) and a uint32
    /// (the item id). `None` unless exactly one command in the schema fits.
    pub fn from_schema(schema: &Schema) -> Option<Self> {
        let mut found = schema.entries().iter().filter_map(|e| {
            let cmd_id = e.cmd_id?;
            let maps = e
                .fields
                .iter()
                .filter(|f| f.type_name.starts_with("map<uint32,"))
                .count();
            if maps < 2 {
                return None;
            }
            let mut lists = e.fields.iter().filter(|f| f.repeated).filter_map(|list| {
                let [a, b] = &schema.by_name(&list.type_name)?.fields[..] else {
                    return None;
                };
                let (count, id) = if a.type_name == "int32" { (a, b) } else { (b, a) };
                let fits = count.type_name == "int32" && id.type_name == "uint32" && !count.repeated && !id.repeated;
                fits.then_some(Self {
                    cmd_id,
                    list: list.number,
                    id: id.number,
                    count: count.number,
                })
            });
            match (lists.next(), lists.next()) {
                (Some(m), None) => Some(m),
                _ => None,
            }
        });
        match (found.next(), found.next()) {
            (Some(m), None) => Some(m),
            _ => None,
        }
    }

    pub fn decode(&self, cmd_id: u16, fields: &[Field]) -> Option<Decoded> {
        (cmd_id == self.cmd_id).then(|| {
            Decoded::Materials(
                nested(fields, self.list)
                    .map(|f| Material {
                        id: u32_field(&f, self.id),
                        count: u32_field(&f, self.count),
                    })
                    .collect(),
            )
        })
    }
}

/// New drops are always level 0, so of the shared flags only "locked" can be set
/// on a levelled item. Returns 0 (unmapped) unless exactly one candidate is.
fn lock_field(items: &[Vec<Field>], candidates: &[u32], level: u32) -> u32 {
    let mut matches = candidates
        .iter()
        .copied()
        .filter(|&c| items.iter().any(|f| u32_field(f, level) > 0 && bool_field(f, c)));
    match (matches.next(), matches.next()) {
        (Some(n), None) => n,
        _ => 0,
    }
}

pub fn decode(dm: &Datamine, flags: &FlagFields, cmd_id: u16, fields: &[Field]) -> Option<Decoded> {
    if cmd_id == dm.cmd_get_avatar_data_sc_rsp {
        Some(Decoded::Agents(
            nested(fields, dm.agent_data.agents).map(|f| agent(dm, &f)).collect(),
        ))
    } else if cmd_id == dm.cmd_get_weapon_data_sc_rsp {
        let items: Vec<_> = nested(fields, dm.weapon_data.weapons).collect();
        let lock = lock_field(&items, &flags.weapon_shared, dm.weapon_info.level);
        Some(Decoded::WEngines(items.iter().map(|f| wengine(dm, lock, f)).collect()))
    } else if cmd_id == dm.cmd_get_equip_data_sc_rsp {
        let items: Vec<_> = nested(fields, dm.equip_data.discs).collect();
        let lock = lock_field(&items, &flags.disc_shared, dm.disc_info.level);
        Some(Decoded::Discs(
            items.iter().map(|f| disc(dm, lock, flags.disc_trash, f)).collect(),
        ))
    } else {
        None
    }
}

/// All parseable sub-messages stored under `number`.
fn nested(fields: &[Field], number: u32) -> impl Iterator<Item = Vec<Field>> + '_ {
    fields
        .iter()
        .filter(move |f| f.number == number)
        .filter_map(|f| f.bytes())
        .filter_map(|b| wire::parse(b).ok())
}

fn u32_field(fields: &[Field], number: u32) -> u32 {
    fields
        .iter()
        .find(|f| f.number == number)
        .and_then(Field::varint)
        .unwrap_or(0) as u32
}

/// Field number 0 means "unmapped" and always reads false.
fn bool_field(fields: &[Field], number: u32) -> bool {
    number != 0 && u32_field(fields, number) != 0
}

pub fn agent(dm: &Datamine, f: &[Field]) -> Agent {
    let a = &dm.agent_info;
    Agent {
        id: u32_field(f, a.id),
        level: u32_field(f, a.level),
        promotion: u32_field(f, a.promotion),
        weapon_uid: u32_field(f, a.weapon_uid),
        mindscape: u32_field(f, a.mindscape),
        skills: nested(f, a.skills)
            .map(|s| SkillLevel {
                skill_type: u32_field(&s, dm.agent_skill.skill_type),
                level: u32_field(&s, dm.agent_skill.level),
            })
            .collect(),
        dressed_equips: nested(f, a.dressed_equips)
            .map(|e| DressedEquip {
                uid: u32_field(&e, dm.agent_equip.uid),
                slot: u32_field(&e, dm.agent_equip.slot),
            })
            .collect(),
    }
}

pub fn wengine(dm: &Datamine, lock: u32, f: &[Field]) -> WEngine {
    let w = &dm.weapon_info;
    WEngine {
        id: u32_field(f, w.id),
        uid: u32_field(f, w.uid),
        level: u32_field(f, w.level),
        phase: u32_field(f, w.phase),
        modification: u32_field(f, w.modification),
        lock: bool_field(f, lock),
    }
}

fn disc_stat(dm: &Datamine, f: &[Field]) -> DiscStat {
    let s = &dm.disc_stat;
    DiscStat {
        key: u32_field(f, s.key),
        base_value: u32_field(f, s.base_value),
        add_value: u32_field(f, s.add_value),
    }
}

pub fn disc(dm: &Datamine, lock: u32, trash: u32, f: &[Field]) -> DriveDisc {
    let d = &dm.disc_info;
    DriveDisc {
        uid: u32_field(f, d.uid),
        id: u32_field(f, d.id),
        level: u32_field(f, d.level),
        main_stat: nested(f, d.main_stat)
            .next()
            .map(|s| disc_stat(dm, &s))
            .unwrap_or_default(),
        sub_stats: nested(f, d.sub_stats).map(|s| disc_stat(dm, &s)).collect(),
        lock: bool_field(f, lock),
        trash: bool_field(f, trash),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::schema::SchemaField;
    use crate::proto::wire::{message, varint};

    /// Field numbers outside the vendored mappings.
    const LOCK: u32 = 20;
    const NEW: u32 = 21;
    const TRASH: u32 = 22;

    fn flags() -> FlagFields {
        FlagFields {
            disc_shared: vec![NEW, LOCK],
            weapon_shared: vec![NEW, LOCK],
            disc_trash: TRASH,
        }
    }

    #[test]
    fn vendored_flag_fields() {
        let schema = Schema::from_json(crate::vendored::NAP).unwrap();
        let f = FlagFields::from_schema(&Datamine::vendored(), &schema);
        assert_eq!(
            f,
            FlagFields {
                disc_shared: vec![7, 5],
                weapon_shared: vec![9, 4],
                disc_trash: 10,
            }
        );
    }

    #[test]
    fn vendored_material_fields() {
        let schema = Schema::from_json(crate::vendored::NAP).unwrap();
        let m = MaterialFields::from_schema(&schema).unwrap();
        assert_eq!(m.cmd_id, 7988);
    }

    /// A schema with one command shaped like the item response per id given.
    fn item_schema(cmd_ids: &[u16]) -> Schema {
        let field = |number, type_name: &str, repeated| SchemaField {
            number,
            name: format!("f{number}"),
            type_name: type_name.into(),
            xor_value: None,
            is_native_type: !type_name.starts_with("map") && type_name != "Stack",
            is_enum: false,
            repeated,
        };
        let mut entries = vec![SchemaEntry {
            name: "Stack".into(),
            cmd_id: None,
            fields: vec![field(8, "uint32", false), field(4, "int32", false)],
        }];
        entries.extend(cmd_ids.iter().map(|&c| SchemaEntry {
            name: format!("Cmd{c}"),
            cmd_id: Some(c),
            fields: vec![
                field(1, "uint32", true),
                field(3, "map<uint32, A>", false),
                field(6, "map<uint32, B>", false),
                field(10, "Stack", true),
            ],
        }));
        Schema::from_entries(entries)
    }

    #[test]
    fn materials_by_shape() {
        let m = MaterialFields::from_schema(&item_schema(&[9])).unwrap();
        assert_eq!((m.cmd_id, m.list, m.id, m.count), (9, 10, 8, 4));
        let stack = |id, count| message(10, &[varint(4, count), varint(8, id)]);
        let fields = [stack(10, 4_000_000), varint(1, 7), stack(100110, 3)];
        let Some(Decoded::Materials(got)) = m.decode(9, &fields) else {
            panic!()
        };
        let got: Vec<_> = got.iter().map(|m| (m.id, m.count)).collect();
        assert_eq!(got, [(10, 4_000_000), (100110, 3)]);
        assert_eq!(m.decode(8, &fields), None);
    }

    #[test]
    fn materials_need_exactly_one_matching_command() {
        assert_eq!(MaterialFields::from_schema(&item_schema(&[])), None);
        assert_eq!(MaterialFields::from_schema(&item_schema(&[9, 11])), None);
    }

    #[test]
    fn lock_field_needs_one_unambiguous_candidate() {
        let item = |level, set: &[u32]| {
            let mut f = vec![varint(1, level)];
            f.extend(set.iter().map(|&n| varint(n, 1)));
            wire::parse(&wire::encode(&f)).unwrap()
        };
        // "new" is only ever on level 0 items
        let items = [item(0, &[NEW]), item(15, &[LOCK])];
        assert_eq!(lock_field(&items, &[NEW, LOCK], 1), LOCK);
        // no levelled item has either flag
        assert_eq!(lock_field(&[item(0, &[LOCK]), item(15, &[])], &[NEW, LOCK], 1), 0);
        // both do
        assert_eq!(lock_field(&[item(15, &[NEW, LOCK])], &[NEW, LOCK], 1), 0);
    }

    #[test]
    fn discs_with_varying_substat_counts() {
        let dm = Datamine::vendored();
        let d = &dm.disc_info;
        let s = &dm.disc_stat;
        let stat = |key, add| {
            message(
                d.sub_stats,
                &[varint(s.key, key), varint(s.base_value, 10), varint(s.add_value, add)],
            )
        };
        let mut fields = Vec::new();
        for n in 2..=4u64 {
            let mut inner = vec![
                varint(d.uid, 1000 + n),
                varint(d.id, 31543),
                varint(d.level, 15),
                message(d.main_stat, &[varint(s.key, 20103), varint(s.base_value, 1)]),
                varint(99, 7), // unknown field, ignored
            ];
            if n == 2 {
                inner.push(varint(LOCK, 1));
            }
            if n == 3 {
                inner.push(varint(TRASH, 1));
            }
            inner.extend((0..n).map(|i| stat(11102 + i, i)));
            fields.push(message(dm.equip_data.discs, &inner));
        }
        fields.push(varint(1, 3)); // unrelated top-level field

        let Some(Decoded::Discs(discs)) = decode(&dm, &flags(), dm.cmd_get_equip_data_sc_rsp, &fields) else {
            panic!()
        };
        assert_eq!(discs.len(), 3);
        assert_eq!(discs[0].sub_stats.len(), 2);
        assert_eq!(discs[2].sub_stats.len(), 4);
        assert_eq!(
            discs[2].sub_stats[3],
            DiscStat {
                key: 11105,
                base_value: 10,
                add_value: 3
            }
        );
        assert_eq!(discs[1].main_stat.key, 20103);
        assert_eq!((discs[1].uid, discs[1].id, discs[1].level), (1003, 31543, 15));
        assert_eq!((discs[0].lock, discs[0].trash), (true, false));
        assert_eq!((discs[1].lock, discs[1].trash), (false, true));
        assert_eq!((discs[2].lock, discs[2].trash), (false, false));
    }

    #[test]
    fn agents_and_wengines() {
        let dm = Datamine::vendored();
        let a = &dm.agent_info;
        let agent_msg = message(
            dm.agent_data.agents,
            &[
                varint(a.id, 1011),
                varint(a.level, 60),
                varint(a.promotion, 6),
                varint(a.weapon_uid, 77),
                varint(a.mindscape, 2),
                message(
                    a.skills,
                    &[varint(dm.agent_skill.skill_type, 5), varint(dm.agent_skill.level, 7)],
                ),
                message(
                    a.skills,
                    &[varint(dm.agent_skill.skill_type, 0), varint(dm.agent_skill.level, 12)],
                ),
                message(
                    a.dressed_equips,
                    &[varint(dm.agent_equip.uid, 5), varint(dm.agent_equip.slot, 1)],
                ),
            ],
        );
        let Some(Decoded::Agents(agents)) = decode(&dm, &flags(), dm.cmd_get_avatar_data_sc_rsp, &[agent_msg]) else {
            panic!()
        };
        assert_eq!(agents.len(), 1);
        let ag = &agents[0];
        assert_eq!(
            (ag.id, ag.level, ag.promotion, ag.weapon_uid, ag.mindscape),
            (1011, 60, 6, 77, 2)
        );
        assert_eq!(ag.skill(skill_type::CORE), Some(7));
        assert_eq!(ag.skill(skill_type::BASIC), Some(12));
        assert_eq!(ag.skill(skill_type::ASSIST), None);
        assert_eq!(ag.dressed_equips, vec![DressedEquip { uid: 5, slot: 1 }]);

        let w = &dm.weapon_info;
        let wmsg = message(
            dm.weapon_data.weapons,
            &[
                varint(w.id, 12001),
                varint(w.uid, 77),
                varint(w.phase, 5),
                varint(w.modification, 5),
                varint(w.level, 60),
                varint(LOCK, 1),
            ],
        );
        let Some(Decoded::WEngines(ws)) = decode(&dm, &flags(), dm.cmd_get_weapon_data_sc_rsp, &[wmsg]) else {
            panic!()
        };
        assert_eq!(
            ws,
            vec![WEngine {
                id: 12001,
                uid: 77,
                level: 60,
                phase: 5,
                modification: 5,
                lock: true
            }]
        );
    }

    #[test]
    fn unknown_cmd() {
        let dm = Datamine::vendored();
        assert_eq!(decode(&dm, &flags(), 1, &[varint(1, 1)]), None);
    }
}
