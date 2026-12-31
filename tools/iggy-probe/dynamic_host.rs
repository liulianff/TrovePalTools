//! The player thread drains this queue only after an EI call returns.
//! Item definitions, stats, initial inventory/market, and declarative scene
//! events come from items.json; names/descriptions/rarities come from the
//! user's built-in Trove language archives via LocaleMap.
use super::{json, VecDeque, J};
use crate::items::{
    catalog, parse_scene_events, Catalog, LocaleMap, MarketListing, SceneEventRule, WorldState,
};

pub(super) struct World {
    pub scene: String,
    pub pending: VecDeque<J>,
    pub state: WorldState,
    locale: LocaleMap,
    extra_events: Vec<SceneEventRule>,
    dispatched: std::collections::BTreeSet<usize>,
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
            scene: String::new(),
            pending: VecDeque::new(),
            state: WorldState::from_catalog(catalog()),
            locale: LocaleMap::default(),
            extra_events: Vec::new(),
            dispatched: Default::default(),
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
    pub fn hydrate(&mut self, seed: &J, locale_json: &J, extra_events_json: &J) {
        self.begin_invoke();
        self.locale = LocaleMap::from_json(locale_json);
        self.extra_events = parse_scene_events(extra_events_json).unwrap_or_default();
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
        // One full bag page needs 50 slot/icon pairs plus its title.
        if self.pending.len() < 128 {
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

    // A dynamic callback can itself schedule another redraw on the next frame.
    // Only a new explicit invocation or a new session re-arms opted-in calls.
    pub fn begin_invoke(&mut self) {
        self.dispatched.clear();
    }

    fn apply_declarative(&mut self, name: &str, args: &[J]) -> Option<J> {
        let cat = catalog();
        let matched: Vec<_> = self
            .extra_events
            .iter()
            .chain(cat.scene_events.iter())
            .enumerate()
            .filter(|(_, r)| {
                (r.scene == "*" || r.scene == self.scene)
                    && r.event == name
                    && Catalog::match_rule_args(r, args)
            })
            .map(|(index, rule)| (index, rule.clone()))
            .collect();
        if matched.is_empty() {
            return None;
        }
        let mut reply = json!({"$iggy":"undefined"});
        for (index, rule) in matched {
            if let Some(u) = &rule.state_update {
                if u.reset_world {
                    self.state = WorldState::from_catalog(cat);
                    self.dirty = true;
                }
                if u.add_flux != 0 {
                    let next = (self.state.flux as i64)
                        .saturating_add(u.add_flux)
                        .clamp(0, 999_999_999) as u64;
                    self.state.flux = next;
                    self.dirty = true;
                }
                if let Some((id, qty)) = &u.give_item {
                    if self.state.add_item(id, *qty, cat).is_some() {
                        self.dirty = true;
                    }
                }
                if let Some((id, qty)) = &u.consume_item {
                    if self.state.remove_item(id, *qty) {
                        self.dirty = true;
                    }
                }
                if let Some(id) = &u.equip_item {
                    if self.state.equip_item(id, cat).is_some() {
                        self.dirty = true;
                    }
                }
                if let Some(slot) = &u.unequip_slot {
                    if self.state.equipped.remove(slot).is_some() {
                        self.dirty = true;
                    }
                }
                if let Some(sel) = &u.set_selected_item {
                    if cat.by_id(sel).is_some() {
                        self.state.selected_item = Some(sel.clone());
                        self.dirty = true;
                    }
                }
                if let Some(q) = u.set_quest_progress {
                    self.state.quest_progress = q.min(10);
                    self.dirty = true;
                }
            }
            if !rule.calls_once_per_invoke || self.dispatched.insert(index) {
                for (fn_name, tmpl) in &rule.calls {
                    let expanded = cat.expand_args(tmpl, args, &self.state, &self.locale);
                    self.push(fn_name, expanded);
                }
            }
            if let Some(rv) = &rule.return_value {
                reply = cat.expand_args(rv, args, &self.state, &self.locale);
            }
        }
        Some(reply)
    }

    pub fn event(&mut self, name: &str, args: &[J]) -> Option<J> {
        let arg = |i: usize| args.get(i).unwrap_or(&J::Null);
        let index = |i: usize| arg(i).as_f64().unwrap_or(0.).max(0.) as usize;
        let coord = |i: usize| arg(i).as_f64().unwrap_or(0.);

        if let Some(reply) = self.apply_declarative(name, args) {
            return Some(reply);
        }

        let cat = catalog();
        match (self.scene.as_str(), name) {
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
                    .filter(|l| !self.state.sold_listings.contains(&l.id))
                    .map(|l| l.id)
                    .collect();
                self.pending.retain(|c| {
                    c["name"] != "addListing"
                        && c["name"] != "Local.SetListingIcon"
                        && c["name"] != "searchSucceeded"
                        && c["name"] != "setCurrencyAmount"
                });
                // MarketplaceItem enables the native action button from the
                // currency balance at construction time, before addListing.
                self.push("setCurrencyAmount", json!([0, self.state.flux]));
                self.push("searchSucceeded", json!([ids.len()]));
                self.hits = Some(ids);
            }
            ("marketplace", "GetListingsRange") if self.hits.is_some() => {
                self.pending
                    .retain(|c| c["name"] != "addListing" && c["name"] != "Local.SetListingIcon");
                let ids = self.hits.as_ref()?.clone();
                let start = index(0).min(ids.len());
                let end = index(1).saturating_add(1).min(ids.len()).min(start + 12);
                let listings: Vec<&MarketListing> = ids
                    .get(start..end)
                    .unwrap_or_default()
                    .iter()
                    .filter(|id| !self.state.sold_listings.contains(id))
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
                    self.push("Local.SetListingIcon", json!([listing.id.to_string(), item.code]));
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
            ("marketplace", "OnPurchaseListing" | "Local.BuyListing") => {
                let id = arg(0)
                    .as_str()
                    .and_then(|s| s.parse::<usize>().ok())
                    .or_else(|| arg(0).as_u64().map(|n| n as usize))?;
                if let Some((_slot, _item_id, _qty, flux)) = self.state.buy_listing(id, cat) {
                    self.dirty = true;
                    self.push("purchaseListingSucceeded", json!([id.to_string()]));
                    self.push("setCurrencyAmount", json!([0, flux]));
                } else {
                    self.push("purchaseListingFailed", json!([id.to_string(), false]));
                }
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
            ("inventory", "OnSortBag") => {
                let first = self.current_bag_first;
                if self.state.sort_bag(first, cat) {
                    self.dirty = true;
                    for slot in first..first + 8 {
                        self.push_slot(slot, first);
                    }
                    self.push(
                        "setWindowName",
                        json!([format!("Sorted · Bag {} / 3", first / 50 + 1)]),
                    );
                }
            }
            ("inventory", "SLOT.ACTIVATE") => {
                let slot = index(0);
                let Some((_slot_key, item_id)) = self.state.equip_from_inventory(slot, cat) else {
                    return None;
                };
                self.dirty = true;
                let item_name = cat
                    .by_id(&item_id)
                    .map_or("", |it| cat.item_name(it, &self.locale))
                    .to_owned();
                self.push("markSlotEquipped", json!([slot, true]));
                self.push("setWindowName", json!([format!("Equipped · {item_name}")]));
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
                let claiming = name != "Local.Quest" && self.state.quest_progress == 10;
                if claiming {
                    self.state.claim_quest_reward(cat);
                }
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
                        for (key, amount) in [
                            (&cat.stat_keys.power_rank, item.stats.power_rank),
                            (&cat.stat_keys.health, item.stats.health),
                        ] {
                            let label = self.locale.active_or_en(key);
                            if amount != 0 && !label.is_empty() {
                                self.push("ADD_STAT", json!([label, format!("+{amount}"), color, 0]));
                            }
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
    fn redraw_guard_limits_calls_but_preserves_sync_replies() {
        let mut host = World { scene: "custom".into(), ..Default::default() };
        let mut rules = json!([{
            "scene":"*", "event":"refresh", "callsOncePerInvoke":true,
            "calls":[{"name":"update","args":[]}], "returnValue":"$flux"
        }]);
        host.hydrate(&J::Null, &test_locale(), &rules);
        for _ in 0..50 {
            assert_eq!(host.event("refresh", &[]), Some(json!(5000)));
        }
        assert_eq!(host.pending.len(), 1);
        host.begin_invoke();
        host.event("refresh", &[]);
        assert_eq!(host.pending.len(), 2);
        host.hydrate(&J::Null, &test_locale(), &rules);
        host.event("refresh", &[]);
        assert_eq!(host.pending.len(), 3);
        rules[0]["callsOncePerInvoke"] = json!(1);
        assert!(parse_scene_events(&rules).is_err());
    }

    #[test]
    fn material_search_binds_catalog_icon_and_purchase_stacks() {
        let mut host = World { scene: "marketplace".into(), ..Default::default() };
        let mut locale = test_locale();
        locale["en"]["$prefabs_item_crafting_chaoscore_item_name"] = json!("Chaos Core");
        host.hydrate(&J::Null, &locale, &J::Null);
        host.event("OnSaveFilters", &[json!(2), json!(0), json!("Chaos Core")]);
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(0), json!(11)]);
        assert_eq!(host.pending[0]["name"], "setCurrencyAmount");
        assert_eq!(host.pending[0]["args"], json!([0, 5000]));
        assert_eq!(host.pending[1]["args"], json!([1]));
        assert_eq!(host.pending[2]["args"][1], "Chaos Core");
        assert_eq!(host.pending[3]["args"], json!(["25", 16]));
        host.event("Local.BuyListing", &[json!("25")]);
        assert_eq!(host.state.item_qty("chaoscore"), 25);
        assert_eq!(host.state.flux, 4275);
        host.pending.clear();
        host.event("OnSearch", &[]);
        assert_eq!(host.pending[0]["args"], json!([0, 4275]));
        assert_eq!(host.pending[1]["args"], json!([0]));
    }

    #[test]
    fn filter_page_and_reset() {
        let mut host = World {
            scene: "marketplace".into(),
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale(), &J::Null);
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(12), json!(23)]);
        // 1 setCurrencyAmount + 1 searchSucceeded + 12 addListing + 12 Local.SetListingIcon
        assert_eq!(host.pending.len(), 26);
        assert_eq!(host.pending[2]["args"][0], "12");
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("水晶")]);
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(0), json!(11)]);
        assert_eq!(host.pending.len(), 12);
        assert_eq!(host.pending[1]["args"][0], 5);
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("智慧珍珠")]);
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(0), json!(11)]);
        assert_eq!(host.pending.len(), 12);
        assert!(host
            .pending
            .iter()
            .filter(|q| q["name"] == "addListing")
            .all(|q| q["args"][1] == "智慧珍珠"));
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("missing")]);
        host.event("OnSearch", &[]);
        assert_eq!(host.pending.len(), 2);
        assert_eq!(host.pending[1]["args"][0], 0);
    }

    #[test]
    fn inventory_tooltip_and_drag_drop() {
        let mut host = World {
            scene: "inventory".into(),
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale(), &J::Null);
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
            scene: "charsheet".into(),
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale(), &J::Null);
        host.event("Local.Character", &[json!(true)]);
        host.event("Local.EquipSlot", &[json!("hat")]);
        host.event("Local.EquipSlot", &[json!("face")]);
        let snapshot = host.take_world_update().expect("dirty world update");
        let mut other = World {
            scene: "tooltip".into(),
            ..Default::default()
        };
        let mut seeded = snapshot.clone();
        seeded["selectedItem"] = json!("sword_crystal");
        other.hydrate(&seeded, &test_locale(), &J::Null);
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
            scene: "pvpscorecard".into(),
            ..Default::default()
        };
        host.event("RequestRewards", &[]);
        assert_eq!(host.pending.len(), 1);
        assert_eq!(host.pending[0]["name"], "setRewardInfo");
        assert_eq!(host.pending[0]["args"], json!([1, 2, 3, 5, 0, 0]));
    }

    #[test]
    fn purchase_equip_and_sort_closed_loop() {
        let mut market = World {
            scene: "marketplace".into(),
            ..Default::default()
        };
        market.hydrate(&J::Null, &test_locale(), &J::Null);
        market.event("OnPurchaseListing", &[json!("2")]);
        assert!(market
            .pending
            .iter()
            .any(|c| c["name"] == "purchaseListingSucceeded" && c["args"] == json!(["2"])));
        assert!(market
            .pending
            .iter()
            .any(|c| c["name"] == "setCurrencyAmount" && c["args"] == json!([0, 4850])));
        let after_buy = market.take_world_update().expect("world after buy");
        assert_eq!(after_buy["flux"], 4850);
        assert_eq!(after_buy["inventory"]["50"], json!(["pearl", 16]));

        let mut inv = World {
            scene: "inventory".into(),
            ..Default::default()
        };
        inv.hydrate(&after_buy, &test_locale(), &J::Null);
        inv.event("SLOT.ACTIVATE", &[json!(4)]);
        let after_equip = inv.take_world_update().expect("world after equip");
        assert_eq!(after_equip["equipped"]["weapon"], "sword_ace");
        inv.pending.clear();
        inv.event("OnSortBag", &[]);
        assert!(inv.pending.iter().any(|c| c["name"] == "setWindowName"));

        let mut sheet = World {
            scene: "charsheet".into(),
            ..Default::default()
        };
        sheet.hydrate(&after_equip, &test_locale(), &J::Null);
        sheet.event("OnShowStats", &[]);
        assert!(sheet
            .pending
            .iter()
            .any(|c| c["name"] == "updateStat" && c["args"][1] == "13900"));
        assert!(sheet
            .pending
            .iter()
            .any(|c| c["name"] == "updateStat" && c["args"][1] == "45200"));
    }

    #[test]
    fn runtime_extra_scene_events_work_for_any_swf_and_wildcard() {
        let extra = json!([
            {
                "scene": "dpsui",
                "event": "RequestRedraw",
                "stateUpdate": {"addFlux": 250},
                "calls": [
                    {"name": "setDamageText", "args": ["PR:$powerRank", 16777215]},
                    {"name": "setDpsText", "args": ["Flux:$flux", 5429487]}
                ]
            }
        ]);
        let mut host = World {
            scene: "dpsui".into(),
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale(), &extra);
        assert!(host.event("RequestRedraw", &[]).is_some());
        assert_eq!(host.pending[0]["name"], "setDamageText");
        assert_eq!(host.pending[0]["args"][0], "PR:12500");
        assert_eq!(host.pending[1]["name"], "setDpsText");
        assert_eq!(host.pending[1]["args"][0], "Flux:5250");
        assert!(host.take_world_update().is_some());
    }

    #[test]
    fn declarative_actions_and_sync_return_value() {
        let extra = json!([
            {
                "scene": "dpsui",
                "event": "RequestRedraw",
                "stateUpdate": {
                    "equipItem": "sword_ace",
                    "giveItem": {"item": "pearl", "qty": 3},
                    "consumeItem": {"item": "crystal", "qty": 8}
                },
                "calls": [
                    {"name": "setDamageText", "args": ["$itemName:pearl:$itemQty:pearl"]}
                ],
                "returnValue": "$powerRank"
            }
        ]);
        let mut host = World {
            scene: "dpsui".into(),
            ..Default::default()
        };
        host.hydrate(&J::Null, &test_locale(), &extra);
        let ret = host.event("RequestRedraw", &[]).expect("declarative reply");
        assert_eq!(ret, json!(13900));
        assert_eq!(host.state.equipped.get("weapon").map(String::as_str), Some("sword_ace"));
        assert_eq!(host.state.item_qty("pearl"), 18);
        assert_eq!(host.state.item_qty("crystal"), 40);
        assert_eq!(host.pending[0]["args"][0], "智慧珍珠:18");
        assert!(host.take_world_update().is_some());
    }
}
