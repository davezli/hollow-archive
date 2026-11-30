//! ID -> name/rarity tables (slim snapshot of nanoka.cc data; see scripts/update-gamedata.py).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::error::Result;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Named {
    pub en: String,
    /// 0-based rarity index: rank + 1 == 3 (B), 4 (A), 5 (S).
    #[serde(default)]
    pub rank: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetName {
    pub en: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameData {
    pub version: String,
    pub characters: BTreeMap<u32, Named>,
    pub equipment: BTreeMap<u32, SetName>,
    pub weapons: BTreeMap<u32, Named>,
}

impl GameData {
    pub fn from_json(json: &str) -> Result<Self> {
        Ok(serde_json::from_str(json)?)
    }

    pub fn vendored() -> Self {
        Self::from_json(crate::vendored::NANOKA).expect("vendored nanoka.json is valid")
    }

    pub fn agent_name(&self, id: u32) -> Option<&str> {
        self.characters.get(&id).map(|n| n.en.as_str())
    }
    pub fn agent_rarity(&self, id: u32) -> Option<u32> {
        self.characters.get(&id).map(|n| n.rank + 1)
    }
    pub fn wengine_name(&self, id: u32) -> Option<&str> {
        self.weapons.get(&id).map(|n| n.en.as_str())
    }
    pub fn wengine_rarity(&self, id: u32) -> Option<u32> {
        self.weapons.get(&id).map(|n| n.rank + 1)
    }
    pub fn set_name(&self, set_id: u32) -> Option<&str> {
        self.equipment.get(&set_id).map(|n| n.en.as_str())
    }
}

/// English name of an exportable material: upgrade materials and Dennies. The
/// item inventory holds much more, which has no name here.
pub fn material_name(id: u32) -> Option<&'static str> {
    static NAMES: LazyLock<BTreeMap<u32, String>> =
        LazyLock::new(|| serde_json::from_str(crate::vendored::MATERIALS).expect("vendored materials.json is valid"));
    NAMES.get(&id).map(String::as_str)
}

/// Whether an id is numbered like an upgrade material, so that one without
/// a name means `materials.json` is behind: skill chips (1001TE), promotion
/// seals (1002TS), W-Engine components (1010TS), Notorious Hunt (1100NN) and Expert Challenge (1105NN).
pub fn is_upgrade_material(id: u32) -> bool {
    matches!(id, 100_100..=100_299 | 101_000..=101_099 | 110_000..=110_099 | 110_500..=110_599)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_names() {
        assert_eq!(material_name(10), Some("Denny"));
        assert_eq!(material_name(100111), Some("Basic Burn Chip"));
        assert_eq!(material_name(501), None);
        assert!(is_upgrade_material(100137) && is_upgrade_material(100211) && is_upgrade_material(110516));
        assert!(is_upgrade_material(101036));
        assert_eq!(material_name(101020), Some("Reinforced Attack Component"));
        assert!(!is_upgrade_material(10) && !is_upgrade_material(100941) && !is_upgrade_material(300001));

        // Keys must stay distinct or one count would overwrite another.
        let all: BTreeMap<u32, String> = serde_json::from_str(crate::vendored::MATERIALS).unwrap();
        let keys: std::collections::BTreeSet<_> = all.values().map(|n| crate::export::to_good_key(n)).collect();
        assert_eq!(keys.len(), all.len());
    }

    #[test]
    fn vendored_lookups() {
        let g = GameData::vendored();
        assert_eq!(g.version, "3.2");
        assert_eq!(g.agent_name(1011), Some("Anby"));
        assert_eq!(g.agent_rarity(1011), Some(4));
        assert_eq!(g.set_name(31000), Some("Woodpecker Electro"));
        assert_eq!(g.wengine_name(12001), Some("[Lunar] Pleniluna"));
        assert_eq!(g.wengine_rarity(12001), Some(3));
        assert_eq!(g.agent_name(0), None);
    }
}
