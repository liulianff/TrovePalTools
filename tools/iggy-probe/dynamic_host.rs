//! The player thread drains this queue only after an EI call returns.
//! Item definitions, stats, initial inventory/market, and declarative scene
//! events come from items.json; names/descriptions/rarities come from the
//! user's built-in Trove language archives via LocaleMap.
use super::{json, VecDeque, J};
use crate::items::{catalog, LocaleMap, MarketListing, WorldState};

pub(super) struct World {
    pub scene: &'static str,
    pub pending: VecDeque<J>,
    pub state: WorldState,
    locale: LocaleMap,
    dirty: bool,
    query: String,
    category_id: Option<i64>,
    sort: bool,
    hits: Option<Vec<usize>>,
    last_slot: Option<usize>,
    current_bag_first: usize,
}

impl Default for World {
    fn default() -> Self {
        Self {
            scene: "",
            pending: VecDeque::new(),
            state: WorldState::from_catalog(catalog()),
            locale: LocaleMap::default(),
            dirty: false,
            query: String::new(),
            category_id: None,
            sort: false,
            hits: None,
            last_slot: None,
            current_bag_first: 0,
        }
    }
}

impl World {
    pub fn hydrate(&mut self, seed: &J, locale_json: &J) {
        self.locale = LocaleMap::from_json(locale_json);
        self.state = if seed.is_object() {
            WorldState::from_json(seed, catalog())
        } else {
            WorldState::from_catalog(catalog())
        };
        self.dirty = false;
    }

    pub fn take_world_update(&mut self) -> Option<J> {
        if self.dirty {
            self.dirty = false;
            Some(self.state.to_json())
        } else {
            None
        }
    }

    fn push(&mut self, name: &str, args: J) {
        if self.pending.len() < 64 {
            self.pending
                .push_back(json!({"name":name,"args":args,"dynamic":true}));
        }
    }

    fn push_tooltip(&mut self, item_id: &str, x: f64, y: f64) {
        let cat = catalog();
        let Some(item) = cat.by_id(item_id) else {
            return;
        };
        let (title, rarity, color, desc, stats) = cat.tooltip_fields(item, &self.locale);
        self.push(
            "Local.ShowTooltip",
            json!([title, rarity, color, desc, stats, x, y]),
        );
    }

    fn push_slot(&mut self, slot: usize, first: usize) {
        let cat = catalog();
        let local_idx = slot - first;
        if let Some((item_id, qty)) = self.state.inventory.get(&slot).cloned() {
            if let Some(item) = cat.by_id(&item_id) {
                let name = cat.item_name(item, &self.locale).to_owned();
                self.push(
                    "setSlot",
                    json!([slot, name, "", qty, item.rarity, true, 0, true, 1]),
                );
                self.push("Local.SetSlotIcon", json!([local_idx, item.code]));
            }
        } else {
            self.push("clearSlot", json!([slot]));
            self.push("Local.SetSlotIcon", json!([local_idx, -1]));
        }
    }

    fn push_character_stats(&mut self) {
        let cat = catalog();
        let stats = cat.calc_stats(&self.state.equipped);
        let power = stats.power_rank.to_string();
        let health = stats.health.to_string();
        self.push("updateStat", json!([0, power, "", false]));
        self.push("updateStat", json!([1, health, "", false]));
        self.push("setName", json!([format!("TrovePal · {power}")]));
        for (slot_key, clip_name) in [
            ("weapon", "gearWeapon"),
            ("hat", "gearHat"),
            ("face", "gearFace"),
        ] {
            let icon_code = self
                .state
                .equipped
                .get(slot_key)
                .and_then(|id| cat.by_id(id))
                .map_or(-1, |it| it.code as i64);
            self.push("Local.SetGearIcon", json!([clip_name, icon_code]));
        }
    }

    fn apply_declarative(&mut self, name: &str) -> bool {
        let cat = catalog();
        let matched: Vec<(String, J)> = cat
            .scene_events
            .iter()
            .filter(|r| r.scene == self.scene && r.event == name)
            .flat_map(|r| r.calls.clone())
            .collect();
        if matched.is_empty() {
            return false;
        }
        for (fn_name, args) in matched {
            self.push(&fn_name, args);
        }
        true
    }

    pub fn event(&mut self, name: &str, args: &[J]) -> Option<J> {
        let arg = |i: usize| args.get(i).unwrap_or(&J::Null);
        let index = |i: usize| arg(i).as_f64().unwrap_or(0.).max(0.) as usize;
        let coord = |i: usize| arg(i).as_f64().unwrap_or(0.);

        if self.apply_declarative(name) {
            return Some(json!({"$iggy":"undefined"}));
        }

        let cat = catalog();
        match (self.scene, name) {
            ("marketplace", "OnSaveFilters") => {
                let raw_cat = arg(0).as_f64().unwrap_or(-1.) as i64;
                self.category_id = (raw_cat > 0).then_some(raw_cat);
                self.query = arg(2)
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(64)
                    .collect::<String>()
                    .to_lowercase();
                self.sort = index(4) != 0;
            }
            ("marketplace", "OnSearch") => {
                let ids: Vec<usize> = cat
                    .filter_market(
                        &cat.initial_market,
                        self.category_id,
                        &self.query,
                        self.sort,
                        &self.locale,
                    )
                    .into_iter()
                    .map(|l| l.id)
                    .collect();
                self.pending
                    .retain(|c| c["name"] != "addListing" && c["name"] != "searchSucceeded");
                self.push("searchSucceeded", json!([ids.len()]));
                self.hits = Some(ids);
            }
            ("marketplace", "GetListingsRange") if self.hits.is_some() => {
                self.pending.retain(|c| c["name"] != "addListing");
                let ids = self.hits.as_ref()?.clone();
                let start = index(0).min(ids.len());
                let end = index(1).saturating_add(1).min(ids.len()).min(start + 12);
                let listings: Vec<&MarketListing> = ids
                    .get(start..end)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|id| cat.initial_market.iter().find(|l| l.id == *id))
                    .collect();
                for listing in listings {
                    let Some(item) = cat.by_id(&listing.item_id) else {
                        continue;
                    };
                    let item_name = cat.item_name(item, &self.locale).to_owned();
                    self.push(
                        "addListing",
                        json!([
                            listing.id.to_string(),
                            item_name,
                            listing.qty,
                            0,
                            listing.price,
                            "",
                            listing.seller,
                            listing.tag
                        ]),
                    );
                }
            }
            ("marketplace", "Local.SelectListing") => {
                let id = arg(0).as_str()?.parse::<usize>().ok()?;
                let listing = cat.initial_market.iter().find(|l| l.id == id)?;
                let item = cat.by_id(&listing.item_id)?;
                let item_name = cat.item_name(item, &self.locale).to_owned();
                self.state.selected_item = Some(item.id.clone());
                self.dirty = true;
                self.push("setSearchString", json!([item_name]));
            }
            ("inventory", "SetShownSlots") => {
                let first = index(0);
                if first >= 150 || first % 50 != 0 {
                    return None;
                }
                self.current_bag_first = first;
                self.pending
                    .retain(|c| c["name"] != "setSlot" && c["name"] != "Local.SetSlotIcon");
                let occupied: Vec<usize> = self
                    .state
                    .inventory
                    .keys()
                    .copied()
                    .filter(|&s| s >= first && s < first + 50)
                    .take(8)
                    .collect();
                for slot in occupied {
                    self.push_slot(slot, first);
                }
                self.push(
                    "setWindowName",
                    json!([format!("Bag {} / 3", first / 50 + 1)]),
                );
            }
            ("inventory", "Local.SelectSlot") => {
                let slot = index(0);
                if slot >= 150 {
                    return None;
                }
                let item_name = if let Some((id, _)) = self.state.inventory.get(&slot) {
                    self.state.selected_item = Some(id.clone());
                    self.dirty = true;
                    cat.by_id(id)
                        .map_or("Empty", |it| cat.item_name(it, &self.locale))
                        .to_owned()
                } else {
                    "Empty".to_owned()
                };
                if let Some(last) = self.last_slot.replace(slot) {
                    self.push("unhighlightSlot", json!([last]));
                }
                self.push("highlightSlot", json!([slot]));
                self.push(
                    "setWindowName",
                    json!([format!("{} · {item_name}", slot + 1)]),
                );
            }
            ("inventory", "Local.DragDrop") => {
                let from = index(0);
                let to = index(1);
                if !self.state.swap_slots(from, to) {
                    return Some(json!({"$iggy":"undefined"}));
                }
                self.dirty = true;
                let first = self.current_bag_first;
                if from >= first && from < first + 50 {
                    self.push_slot(from, first);
                }
                if to >= first && to < first + 50 {
                    self.push_slot(to, first);
                }
                let label = self
                    .state
                    .inventory
                    .get(&to)
                    .and_then(|(id, _)| cat.by_id(id))
                    .map_or("Empty", |it| cat.item_name(it, &self.locale))
                    .to_owned();
                self.push(
                    "setWindowName",
                    json!([format!("Moved → {} · {label}", to + 1)]),
                );
            }
            ("inventory", "SLOT.POINTER_ENTER") => {
                let slot = index(0);
                if let Some((item_id, _)) = self.state.inventory.get(&slot).cloned() {
                    self.state.selected_item = Some(item_id.clone());
                    self.dirty = true;
                    self.push_tooltip(&item_id, coord(1), coord(2));
                }
            }
            ("inventory", "SLOT.POINTER_LEAVE" | "TOOLTIP.HIDE") => {
                self.push("Local.HideTooltip", json!([]));
            }
            ("inventory", "OnTabClicked") => {
                self.push("setWindowName", json!([arg(0).as_str().unwrap_or("Bag")]));
            }
            ("charsheet", "Local.Character" | "OnShowTab" | "OnShowStats") => {
                if name == "Local.Character" && arg(0) == true {
                    self.state.cycle_equip("weapon", cat);
                    self.dirty = true;
                }
                self.push_character_stats();
            }
            ("charsheet", "Local.EquipSlot") => {
                let slot = arg(0).as_str()?;
                if !matches!(slot, "weapon" | "hat" | "face") {
                    return None;
                }
                self.state.cycle_equip(slot, cat);
                self.dirty = true;
                self.push_character_stats();
            }
            ("charsheet", "SLOT.POINTER_ENTER") => {
                let slot_key = match index(0) {
                    1 => Some("weapon"),
                    2 => Some("hat"),
                    3 => Some("face"),
                    _ => None,
                };
                if let Some(key) = slot_key {
                    if let Some(item_id) = self.state.equipped.get(key).cloned() {
                        self.push_tooltip(&item_id, coord(1), coord(2));
                    }
                }
            }
            ("charsheet", "SLOT.POINTER_LEAVE" | "TOOLTIP.HIDE") => {
                self.push("Local.HideTooltip", json!([]));
            }
            ("tinyquestui", "Local.Quest" | "OnClaimAllQuest" | "OnClaimRewards") => {
                self.state.quest_progress = match self.state.quest_progress {
                    0 => 7,
                    10 => 1,
                    n => n + 1,
                };
                let progress = self.state.quest_progress;
                self.dirty = true;
                self.push("setProgress", json!([0, 0, progress, 10]));
                self.push("setProgressText", json!([0, 0, format!("{progress} / 10")]));
                self.push("setClaimVisible", json!([0, 0, progress == 10]));
            }
            ("tooltip" | "worldtooltip", "Local.SyncSharedTooltip") => {
                if let Some(item_id) = self.state.selected_item.clone() {
                    if let Some(item) = cat.by_id(&item_id) {
                        let (title, rarity, color, _desc, _stats) =
                            cat.tooltip_fields(item, &self.locale);
                        self.push("Local.SetTooltipTitle", json!([title]));
                        self.push("CLEAR_STATS", json!([]));
                        self.push("ADD_STAT", json!([rarity, "", color, 0]));
                        if item.stats.power_rank != 0 {
                            let lbl = self
                                .locale
                                .active_or_en(&cat.stat_keys.power_rank, "Power Rank");
                            self.push(
                                "ADD_STAT",
                                json!([lbl, format!("+{}", item.stats.power_rank), color, 0]),
                            );
                        }
                        if item.stats.health != 0 {
                            let lbl = self
                                .locale
                                .active_or_en(&cat.stat_keys.health, "Maximum Health");
                            self.push(
                                "ADD_STAT",
                                json!([lbl, format!("+{}", item.stats.health), color, 0]),
                            );
                        }
                        self.push("REDRAW", json!([]));
                    }
                }
            }
            _ => return None,
        }
        Some(json!({"$iggy":"undefined"}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_locale() -> J {
        json!({
            "en": {
                "$prefabs_item_crafting_flux_item_name": "Flux",
                "$prefabs_item_crafting_pearl_item_name": "Pearl of Wisdom",
                "$prefabs_item_crafting_crystal_item_name": "Crystal",
                "$Rarity_Uncommon": "Uncommon",
                "$Rarity_Crystal": "Crystal",
                "$Stat_PowerRank": "Power Rank"
            },
            "active": {
                "$prefabs_item_crafting_flux_item_name": "原晶",
                "$prefabs_item_crafting_pearl_item_name": "智慧珍珠",
                "$prefabs_item_crafting_crystal_item_name": "水晶",
                "$Rarity_Uncommon": "罕见",
                "$Stat_PowerRank": "战斗力"
            }
        })
    }

    #[test]
    fn filter_page_and_reset() {
        let mut host = World {
            scene: "marketplace",
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale());
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(12), json!(23)]);
        assert_eq!(host.pending.len(), 13);
        assert_eq!(host.pending[1]["args"][0], "12");
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("水晶")]);
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(0), json!(11)]);
        assert_eq!(host.pending.len(), 6);
        assert_eq!(host.pending[0]["args"][0], 5);
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("智慧珍珠")]);
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(0), json!(11)]);
        assert_eq!(host.pending.len(), 6);
        assert!(host
            .pending
            .iter()
            .skip(1)
            .all(|q| q["args"][1] == "智慧珍珠"));
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("missing")]);
        host.event("OnSearch", &[]);
        assert_eq!(host.pending.len(), 1);
        assert_eq!(host.pending[0]["args"][0], 0);
    }

    #[test]
    fn inventory_tooltip_and_drag_drop() {
        let mut host = World {
            scene: "inventory",
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale());
        host.event("SetShownSlots", &[json!(0), json!(50)]);
        host.pending.clear();
        host.event("SLOT.POINTER_ENTER", &[json!(0), json!(100), json!(200)]);
        let tip = host
            .pending
            .iter()
            .find(|c| c["name"] == "Local.ShowTooltip")
            .unwrap();
        assert_eq!(tip["args"][0], "原晶");
        host.pending.clear();
        host.event("SLOT.POINTER_LEAVE", &[]);
        assert_eq!(host.pending[0]["name"], "Local.HideTooltip");
        host.pending.clear();
        host.event("Local.DragDrop", &[json!(0), json!(1)]);
        assert_eq!(host.state.inventory[&0].0, "crystal");
        assert_eq!(host.state.inventory[&1].0, "flux");
        assert!(host.take_world_update().is_some());
    }

    #[test]
    fn charsheet_multi_slot_and_world_sync() {
        let mut host = World {
            scene: "charsheet",
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale());
        host.event("Local.Character", &[json!(true)]);
        host.event("Local.EquipSlot", &[json!("hat")]);
        host.event("Local.EquipSlot", &[json!("face")]);
        let snapshot = host.take_world_update().expect("dirty world update");
        let mut other = World {
            scene: "tooltip",
            ..Default::default()
        };
        let mut seeded = snapshot.clone();
        seeded["selectedItem"] = json!("sword_crystal");
        other.hydrate(&seeded, &test_locale());
        other.event("Local.SyncSharedTooltip", &[]);
        assert!(other
            .pending
            .iter()
            .any(|c| c["name"] == "Local.SetTooltipTitle"));
        assert!(other.pending.iter().any(|c| c["name"] == "REDRAW"));
    }

    #[test]
    fn declarative_scene_event_dispatches_from_json() {
        let mut host = World {
            scene: "pvpscorecard",
            ..Default::default()
        };
        host.event("RequestRewards", &[]);
        assert_eq!(host.pending.len(), 1);
        assert_eq!(host.pending[0]["name"], "setRewardInfo");
        assert_eq!(host.pending[0]["args"], json!([1, 2, 3, 5, 0, 0]));
    }
}
