//! Data-driven Trove item catalog, official game-locale resolution,
//! stat calculation, market filtering, declarative scene events,
//! and cross-SWF shared world state.
use serde_json::{json, Value as J};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::OnceLock,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stats {
    pub power_rank: i64,
    pub health: i64,
    pub damage: i64,
}

#[derive(Clone, Debug)]
pub struct StatKeys {
    pub power_rank: String,
    pub health: String,
    pub damage: String,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub code: usize,
    pub name_key: String,
    pub desc_key: String,
    pub category: String,
    pub category_id: i64,
    pub rarity: u32,
    pub rarity_key: String,
    pub color: u32,
    pub blueprint: String,
    pub equip_slot: Option<String>,
    pub default_qty: u32,
    pub base_price: u64,
    pub stats: Stats,
}

#[derive(Clone, Debug)]
pub struct MarketListing {
    pub id: usize,
    pub item_id: String,
    pub qty: u32,
    pub price: u64,
    pub seller: String,
    pub tag: String,
}

#[derive(Clone, Debug, Default)]
pub struct StateUpdate {
    pub add_flux: i64,
    pub set_selected_item: Option<String>,
    pub set_quest_progress: Option<usize>,
    pub give_item: Option<(String, u32)>,
    pub consume_item: Option<(String, u32)>,
    pub equip_item: Option<String>,
    pub unequip_slot: Option<String>,
    pub reset_world: bool,
}

#[derive(Clone, Debug)]
pub struct SceneEventRule {
    pub scene: String,
    pub event: String,
    pub when_args: Option<Vec<J>>,
    pub calls_once_per_invoke: bool,
    pub state_update: Option<StateUpdate>,
    pub calls: Vec<(String, J)>,
    pub return_value: Option<J>,
}

#[derive(Clone, Debug)]
pub struct Catalog {
    pub version: u64,
    pub icon_scenes: Vec<String>,
    pub stat_keys: StatKeys,
    pub base_stats: Stats,
    pub items: Vec<Item>,
    pub initial_inventory: BTreeMap<usize, (String, u32)>,
    pub initial_equipment: BTreeMap<String, String>,
    pub initial_market: Vec<MarketListing>,
    pub scene_events: Vec<SceneEventRule>,
}

/// Official game strings staged from Live/languages/{en,<locale>}/*.tfa.
#[derive(Clone, Debug, Default)]
pub struct LocaleMap {
    pub en: BTreeMap<String, String>,
    pub active: BTreeMap<String, String>,
}

impl LocaleMap {
    pub fn from_json(v: &J) -> Self {
        let read_map = |name: &str| {
            let mut m = BTreeMap::new();
            if let Some(obj) = v.get(name).and_then(J::as_object) {
                for (k, val) in obj {
                    if let Some(s) = val.as_str() {
                        m.insert(k.clone(), s.to_owned());
                    }
                }
            }
            m
        };
        Self {
            en: read_map("en"),
            active: read_map("active"),
        }
    }

    pub fn active_or_en(&self, key: &str) -> &str {
        self.active
            .get(key)
            .filter(|s| !s.is_empty())
            .or_else(|| self.en.get(key))
            .map(String::as_str)
            .unwrap_or_default()
    }

    fn both(&self, key: &str) -> (&str, &str) {
        (self.active_or_en(key), self.en.get(key).map(String::as_str).unwrap_or_default())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldState {
    pub inventory: BTreeMap<usize, (String, u32)>,
    pub equipped: BTreeMap<String, String>,
    pub quest_progress: usize,
    pub selected_item: Option<String>,
    pub flux: u64,
    pub sold_listings: BTreeSet<usize>,
}

fn safe_blueprint(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.ends_with(".blueprint")
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'[' | b']'))
}

fn parse_stats(v: &J) -> Stats {
    Stats {
        power_rank: v["power_rank"].as_i64().unwrap_or(0),
        health: v["health"].as_i64().unwrap_or(0),
        damage: v["damage"].as_i64().unwrap_or(0),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn safe_str_field(s: &str, max_len: usize) -> bool {
    !s.is_empty() && s.len() <= max_len && !s.contains('\0')
}

fn parse_item_qty(v: &J, ctx: &str) -> Result<(String, u32), String> {
    match v {
        J::String(s) if safe_str_field(s, 64) => Ok((s.clone(), 1)),
        J::Object(m) => {
            for k in m.keys() {
                if !matches!(k.as_str(), "item" | "qty") {
                    return Err(format!("{ctx} unknown key: {k}"));
                }
            }
            let id = m
                .get("item")
                .and_then(J::as_str)
                .filter(|s| safe_str_field(s, 64))
                .ok_or_else(|| format!("{ctx}.item invalid"))?;
            let qty = match m.get("qty") {
                None => 1u32,
                Some(qv) => {
                    let n = qv
                        .as_u64()
                        .ok_or_else(|| format!("{ctx}.qty must be positive integer"))?;
                    if n == 0 || n > 999_999 {
                        return Err(format!("{ctx}.qty out of range 1..=999999"));
                    }
                    n as u32
                }
            };
            Ok((id.to_owned(), qty))
        }
        _ => Err(format!("{ctx} must be item id string or {{item,qty}}")),
    }
}

pub fn parse_scene_events(v: &J) -> Result<Vec<SceneEventRule>, String> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let compact = v.to_string();
    if compact.len() > 65536 {
        return Err("sceneEvents exceeds 64 KiB limit".into());
    }
    let arr = v.as_array().ok_or("sceneEvents must be an array")?;
    if arr.len() > 128 {
        return Err("sceneEvents exceeds 128 rules limit".into());
    }
    let mut rules = Vec::with_capacity(arr.len());
    for (i, entry) in arr.iter().enumerate() {
        let obj = entry
            .as_object()
            .ok_or_else(|| format!("sceneEvents[{i}] must be an object"))?;
        for k in obj.keys() {
            if !matches!(
                k.as_str(),
                "scene" | "event" | "whenArgs" | "stateUpdate" | "calls" | "returnValue"
                    | "callsOncePerInvoke"
            ) {
                return Err(format!("sceneEvents[{i}] unknown key: {k}"));
            }
        }
        let scene = obj
            .get("scene")
            .and_then(J::as_str)
            .filter(|s| safe_str_field(s, 128))
            .ok_or_else(|| format!("sceneEvents[{i}].scene invalid"))?;
        let event = obj
            .get("event")
            .and_then(J::as_str)
            .filter(|s| safe_str_field(s, 128))
            .ok_or_else(|| format!("sceneEvents[{i}].event invalid"))?;
        let when_args = match obj.get("whenArgs") {
            None | Some(J::Null) => None,
            Some(wa) => {
                let a = wa
                    .as_array()
                    .ok_or_else(|| format!("sceneEvents[{i}].whenArgs must be array"))?;
                if a.len() > 32 {
                    return Err(format!("sceneEvents[{i}].whenArgs exceeds 32"));
                }
                Some(a.clone())
            }
        };
        let state_update = match obj.get("stateUpdate") {
            None | Some(J::Null) => None,
            Some(su) => {
                let u = su
                    .as_object()
                    .ok_or_else(|| format!("sceneEvents[{i}].stateUpdate must be object"))?;
                for k in u.keys() {
                    if !matches!(
                        k.as_str(),
                        "addFlux"
                            | "setSelectedItem"
                            | "setQuestProgress"
                            | "giveItem"
                            | "consumeItem"
                            | "equipItem"
                            | "unequipSlot"
                            | "resetWorld"
                    ) {
                        return Err(format!("sceneEvents[{i}].stateUpdate unknown key: {k}"));
                    }
                }
                let give_item = match u.get("giveItem") {
                    None | Some(J::Null) => None,
                    Some(val) => Some(parse_item_qty(
                        val,
                        &format!("sceneEvents[{i}].stateUpdate.giveItem"),
                    )?),
                };
                let consume_item = match u.get("consumeItem") {
                    None | Some(J::Null) => None,
                    Some(val) => Some(parse_item_qty(
                        val,
                        &format!("sceneEvents[{i}].stateUpdate.consumeItem"),
                    )?),
                };
                let equip_item = match u.get("equipItem") {
                    None | Some(J::Null) => None,
                    Some(val) => Some(
                        val.as_str()
                            .filter(|s| safe_str_field(s, 64))
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                format!("sceneEvents[{i}].stateUpdate.equipItem invalid")
                            })?,
                    ),
                };
                let unequip_slot = match u.get("unequipSlot") {
                    None | Some(J::Null) => None,
                    Some(val) => {
                        let s = val.as_str().ok_or_else(|| {
                            format!("sceneEvents[{i}].stateUpdate.unequipSlot must be string")
                        })?;
                        if !matches!(s, "weapon" | "hat" | "face") {
                            return Err(format!(
                                "sceneEvents[{i}].stateUpdate.unequipSlot invalid: {s}"
                            ));
                        }
                        Some(s.to_owned())
                    }
                };
                let reset_world = match u.get("resetWorld") {
                    None | Some(J::Null) => false,
                    Some(val) => val.as_bool().ok_or_else(|| {
                        format!("sceneEvents[{i}].stateUpdate.resetWorld must be boolean")
                    })?,
                };
                Some(StateUpdate {
                    add_flux: u.get("addFlux").and_then(J::as_i64).unwrap_or(0),
                    set_selected_item: u
                        .get("setSelectedItem")
                        .and_then(J::as_str)
                        .map(str::to_owned),
                    set_quest_progress: u
                        .get("setQuestProgress")
                        .and_then(J::as_u64)
                        .map(|n| (n as usize).min(10)),
                    give_item,
                    consume_item,
                    equip_item,
                    unequip_slot,
                    reset_world,
                })
            }
        };
        let calls_arr = obj
            .get("calls")
            .and_then(J::as_array)
            .ok_or_else(|| format!("sceneEvents[{i}].calls must be array"))?;
        if calls_arr.len() > 16 {
            return Err(format!("sceneEvents[{i}].calls exceeds 16"));
        }
        let mut calls = Vec::with_capacity(calls_arr.len());
        for (j, c) in calls_arr.iter().enumerate() {
            let name = c
                .get("name")
                .and_then(J::as_str)
                .filter(|s| safe_str_field(s, 128))
                .ok_or_else(|| format!("sceneEvents[{i}].calls[{j}].name invalid"))?;
            let args = match c.get("args") {
                None | Some(J::Null) => json!([]),
                Some(a) => {
                    let list = a
                        .as_array()
                        .ok_or_else(|| format!("sceneEvents[{i}].calls[{j}].args must be array"))?;
                    if list.len() > 32 {
                        return Err(format!("sceneEvents[{i}].calls[{j}].args exceeds 32"));
                    }
                    a.clone()
                }
            };
            calls.push((name.to_owned(), args));
        }
        let return_value = match obj.get("returnValue") {
            None => None,
            Some(rv) => {
                if !crate::values::valid(rv) {
                    return Err(format!("sceneEvents[{i}].returnValue invalid value"));
                }
                Some(rv.clone())
            }
        };
        rules.push(SceneEventRule {
            scene: scene.to_owned(),
            event: event.to_owned(),
            when_args,
            calls_once_per_invoke: match obj.get("callsOncePerInvoke") {
                None => false,
                Some(J::Bool(value)) => *value,
                _ => return Err(format!("sceneEvents[{i}].callsOncePerInvoke must be boolean")),
            },
            state_update,
            calls,
            return_value,
        });
    }
    Ok(rules)
}

pub fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let root: J = serde_json::from_str(include_str!("items.json")).expect("valid items.json");
        let version = root["version"].as_u64().expect("items.json version");
        assert_eq!(version, 1, "unsupported items.json version");
        let icon_scenes: Vec<String> = root["iconScenes"]
            .as_array()
            .expect("iconScenes array")
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let stat_keys = StatKeys {
            power_rank: root["statKeys"]["power_rank"]
                .as_str()
                .unwrap_or("$Stat_PowerRank")
                .to_owned(),
            health: root["statKeys"]["health"]
                .as_str()
                .unwrap_or("$Stat_MaxHealth")
                .to_owned(),
            damage: root["statKeys"]["damage"]
                .as_str()
                .unwrap_or("$Stat_PhysicalDamage")
                .to_owned(),
        };
        let base_stats = parse_stats(&root["baseStats"]);
        let mut seen_ids = HashSet::new();
        let mut items = Vec::new();
        for (expected_code, entry) in root["items"]
            .as_array()
            .expect("items array")
            .iter()
            .enumerate()
        {
            let id = entry["id"].as_str().expect("item id").to_owned();
            let code = entry["code"].as_u64().expect("item code") as usize;
            let blueprint = entry["blueprint"]
                .as_str()
                .expect("item blueprint")
                .to_owned();
            assert!(seen_ids.insert(id.clone()), "duplicate item id: {id}");
            assert_eq!(code, expected_code, "item code must be sequential: {id}");
            assert!(
                safe_blueprint(&blueprint),
                "unsafe blueprint filename: {blueprint}"
            );
            items.push(Item {
                id,
                code,
                name_key: entry["nameKey"].as_str().unwrap_or("").to_owned(),
                desc_key: entry["descKey"].as_str().unwrap_or("").to_owned(),
                category: entry["category"].as_str().unwrap_or("misc").to_owned(),
                category_id: entry["categoryId"].as_i64().unwrap_or(0),
                rarity: entry["rarity"].as_u64().unwrap_or(1) as u32,
                rarity_key: entry["rarityKey"].as_str().unwrap_or("").to_owned(),
                color: entry["color"].as_u64().unwrap_or(0xffffff) as u32,
                blueprint,
                equip_slot: entry["equipSlot"].as_str().map(str::to_owned),
                default_qty: entry["defaultQty"].as_u64().unwrap_or(1) as u32,
                base_price: entry["basePrice"].as_u64().unwrap_or(100),
                stats: parse_stats(&entry["stats"]),
            });
        }
        let mut initial_inventory = BTreeMap::new();
        for entry in root["initialInventory"].as_array().into_iter().flatten() {
            let slot = entry["slot"].as_u64().unwrap_or(usize::MAX as u64) as usize;
            let Some(item_id) = entry["item"].as_str() else {
                continue;
            };
            if slot < 150 && seen_ids.contains(item_id) {
                let qty = entry["qty"].as_u64().unwrap_or(1).max(1) as u32;
                initial_inventory.insert(slot, (item_id.to_owned(), qty));
            }
        }
        let mut initial_equipment = BTreeMap::new();
        if let Some(obj) = root["initialEquipment"].as_object() {
            for (slot, val) in obj {
                if let Some(item_id) = val.as_str() {
                    if seen_ids.contains(item_id) {
                        initial_equipment.insert(slot.clone(), item_id.to_owned());
                    }
                }
            }
        }
        let mut initial_market = Vec::new();
        for entry in root["initialMarket"].as_array().into_iter().flatten() {
            let Some(item_id) = entry["item"].as_str() else {
                continue;
            };
            if !seen_ids.contains(item_id) {
                continue;
            }
            initial_market.push(MarketListing {
                id: entry["id"].as_u64().unwrap_or(0) as usize,
                item_id: item_id.to_owned(),
                qty: entry["qty"].as_u64().unwrap_or(1).max(1) as u32,
                price: entry["price"].as_u64().unwrap_or(100),
                seller: entry["seller"].as_str().unwrap_or("Local").to_owned(),
                tag: entry["tag"].as_str().unwrap_or("").to_owned(),
            });
        }
        let scene_events = root
            .get("sceneEvents")
            .map(|v| parse_scene_events(v).expect("valid sceneEvents in items.json"))
            .unwrap_or_default();
        Catalog {
            version,
            icon_scenes,
            stat_keys,
            base_stats,
            items,
            initial_inventory,
            initial_equipment,
            initial_market,
            scene_events,
        }
    })
}

impl Catalog {
    pub fn locale_keys(&self) -> HashSet<&str> {
        let mut keys = HashSet::new();
        for k in [
            self.stat_keys.power_rank.as_str(),
            self.stat_keys.health.as_str(),
            self.stat_keys.damage.as_str(),
        ] {
            if !k.is_empty() {
                keys.insert(k);
            }
        }
        for it in &self.items {
            for k in [
                it.name_key.as_str(),
                it.desc_key.as_str(),
                it.rarity_key.as_str(),
            ] {
                if !k.is_empty() {
                    keys.insert(k);
                }
            }
        }
        keys
    }

    pub fn by_id(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|it| it.id == id)
    }

    pub fn by_code(&self, code: usize) -> Option<&Item> {
        self.items.get(code).filter(|it| it.code == code)
    }

    pub fn equip_options(&self, slot: &str) -> Vec<&Item> {
        self.items
            .iter()
            .filter(|it| it.equip_slot.as_deref() == Some(slot))
            .collect()
    }

    pub fn item_name<'a>(&self, item: &'a Item, loc: &'a LocaleMap) -> &'a str {
        loc.active_or_en(&item.name_key)
    }

    pub fn item_desc<'a>(&self, item: &'a Item, loc: &'a LocaleMap) -> &'a str {
        loc.active_or_en(&item.desc_key)
    }

    pub fn rarity_label<'a>(&self, item: &'a Item, loc: &'a LocaleMap) -> &'a str {
        loc.active_or_en(&item.rarity_key)
    }

    pub fn calc_stats(&self, equipped: &BTreeMap<String, String>) -> Stats {
        let mut total = self.base_stats.clone();
        for item_id in equipped.values() {
            if let Some(it) = self.by_id(item_id) {
                total.power_rank += it.stats.power_rank;
                total.health += it.stats.health;
                total.damage += it.stats.damage;
            }
        }
        total
    }

    pub fn filter_market<'a>(
        &'a self,
        listings: &'a [MarketListing],
        category_id: Option<i64>,
        query: &str,
        sort_desc: bool,
        loc: &LocaleMap,
    ) -> Vec<&'a MarketListing> {
        let q = query.trim().to_lowercase();
        let (rarity_filter, cat_filter, text_filter) = if let Some(rest) = q.strip_prefix("rarity:")
        {
            (Some(rest.trim()), None, "")
        } else if let Some(rest) = q.strip_prefix("cat:") {
            (None, Some(rest.trim()), "")
        } else {
            (None, None, q.as_str())
        };
        let mut hits: Vec<&MarketListing> = listings
            .iter()
            .filter(|l| {
                let Some(it) = self.by_id(&l.item_id) else {
                    return false;
                };
                if let Some(cid) = category_id {
                    if cid > 0 && it.category_id != cid {
                        return false;
                    }
                }

                let (rarity_act, rarity_en) = loc.both(&it.rarity_key);
                if let Some(rf) = rarity_filter {
                    return rarity_act.to_lowercase().contains(rf)
                        || rarity_en.to_lowercase().contains(rf);
                }
                if let Some(cf) = cat_filter {
                    return it.category.to_lowercase().contains(cf);
                }
                if text_filter.is_empty() {
                    return true;
                }
                let (name_act, name_en) = loc.both(&it.name_key);
                let (desc_act, desc_en) = loc.both(&it.desc_key);
                let hay = format!(
                    "{name_act} {name_en} {} {rarity_act} {rarity_en} {desc_act} {desc_en}",
                    it.category
                )
                .to_lowercase();
                hay.contains(text_filter)
            })
            .collect();
        if sort_desc {
            hits.sort_by(|a, b| b.price.cmp(&a.price).then_with(|| b.id.cmp(&a.id)));
        } else {
            hits.sort_by(|a, b| a.price.cmp(&b.price).then_with(|| a.id.cmp(&b.id)));
        }
        hits
    }

    pub fn tooltip_fields(&self, item: &Item, loc: &LocaleMap) -> (String, String, u32, String, String) {
        let title = self.item_name(item, loc).to_owned();
        let rarity = self.rarity_label(item, loc).to_owned();
        let desc = truncate_chars(self.item_desc(item, loc), 140);
        let mut parts = Vec::new();
        if item.stats.power_rank != 0 {
            let lbl = loc.active_or_en(&self.stat_keys.power_rank);
            if !lbl.is_empty() {
                parts.push(format!("{lbl} +{}", item.stats.power_rank));
            }
        }
        if item.stats.health != 0 {
            let lbl = loc.active_or_en(&self.stat_keys.health);
            if !lbl.is_empty() {
                parts.push(format!("{lbl} +{}", item.stats.health));
            }
        }
        if item.stats.damage != 0 {
            let lbl = loc.active_or_en(&self.stat_keys.damage);
            if !lbl.is_empty() {
                parts.push(format!("{lbl} +{}", item.stats.damage));
            }
        }
        let stats_line = if item.equip_slot.is_none() && parts.is_empty() {
            let flux_lbl = loc.active_or_en("$prefabs_item_crafting_flux_item_name");
            if flux_lbl.is_empty() {
                String::new()
            } else {
                format!("{} {flux_lbl}", item.base_price)
            }
        } else {
            parts.join("  |  ")
        };
        (title, rarity, item.color, desc, stats_line)
    }

    pub fn uses_icons(&self, scene: &str) -> bool {
        self.icon_scenes.iter().any(|s| s == scene)
    }

    pub fn match_rule_args(rule: &SceneEventRule, event_args: &[J]) -> bool {
        let Some(expected) = &rule.when_args else {
            return true;
        };
        if event_args.len() < expected.len() {
            return false;
        }
        expected
            .iter()
            .enumerate()
            .all(|(i, exp)| exp.is_null() || *exp == event_args[i])
    }

    pub fn expand_args(
        &self,
        template: &J,
        event_args: &[J],
        state: &WorldState,
        loc: &LocaleMap,
    ) -> J {
        match template {
            J::Array(items) => J::Array(
                items
                    .iter()
                    .map(|v| self.expand_args(v, event_args, state, loc))
                    .collect(),
            ),
            J::Object(map) => J::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), self.expand_args(v, event_args, state, loc)))
                    .collect(),
            ),
            J::String(s) => {
                let equip_name = |slot: &str| {
                    state
                        .equipped
                        .get(slot)
                        .and_then(|id| self.by_id(id))
                        .map_or("", |it| self.item_name(it, loc))
                };
                match s.as_str() {
                    "$flux" => json!(state.flux),
                    "$questProgress" => json!(state.quest_progress),
                    "$powerRank" => json!(self.calc_stats(&state.equipped).power_rank),
                    "$health" => json!(self.calc_stats(&state.equipped).health),
                    "$damage" => json!(self.calc_stats(&state.equipped).damage),
                    "$inventoryCount" => json!(state.inventory.len()),
                    "$equippedWeapon" => json!(equip_name("weapon")),
                    "$equippedHat" => json!(equip_name("hat")),
                    "$equippedFace" => json!(equip_name("face")),
                    "$selectedItemName" => {
                        let name = state
                            .selected_item
                            .as_deref()
                            .and_then(|id| self.by_id(id))
                            .map_or("", |it| self.item_name(it, loc));
                        json!(name)
                    }
                    _ => {
                        if let Some(id) = s.strip_prefix("$itemName:") {
                            if !id.is_empty()
                                && id
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                            {
                                let name =
                                    self.by_id(id).map_or("", |it| self.item_name(it, loc));
                                return json!(name);
                            }
                        }
                        if let Some(id) = s.strip_prefix("$itemQty:") {
                            if !id.is_empty()
                                && id
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                            {
                                return json!(state.item_qty(id));
                            }
                        }
                        if let Some(rest) = s.strip_prefix("$arg") {
                            if let Ok(idx) = rest.parse::<usize>() {
                                if idx < 8 {
                                    return event_args.get(idx).cloned().unwrap_or(J::Null);
                                }
                            }
                        }
                        if s.contains('$') {
                            let stats = self.calc_stats(&state.equipped);
                            let sel_name = state
                                .selected_item
                                .as_deref()
                                .and_then(|id| self.by_id(id))
                                .map_or("", |it| self.item_name(it, loc));
                            let mut out = s.to_owned();
                            for prefix in ["$itemName:", "$itemQty:"] {
                                let mut search_from = 0;
                                while let Some(rel) = out[search_from..].find(prefix) {
                                    let start = search_from + rel;
                                    let id_start = start + prefix.len();
                                    let id_len = out[id_start..]
                                        .bytes()
                                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                                        .count();
                                    if id_len == 0 {
                                        search_from = id_start;
                                        continue;
                                    }
                                    let id = &out[id_start..id_start + id_len];
                                    let rep = if prefix == "$itemName:" {
                                        self.by_id(id)
                                            .map_or("", |it| self.item_name(it, loc))
                                            .to_owned()
                                    } else {
                                        state.item_qty(id).to_string()
                                    };
                                    out.replace_range(start..id_start + id_len, &rep);
                                    search_from = start + rep.len();
                                }
                            }
                            out = out
                                .replace("$selectedItemName", sel_name)
                                .replace("$equippedWeapon", equip_name("weapon"))
                                .replace("$equippedHat", equip_name("hat"))
                                .replace("$equippedFace", equip_name("face"))
                                .replace("$inventoryCount", &state.inventory.len().to_string())
                                .replace("$questProgress", &state.quest_progress.to_string())
                                .replace("$powerRank", &stats.power_rank.to_string())
                                .replace("$health", &stats.health.to_string())
                                .replace("$damage", &stats.damage.to_string())
                                .replace("$flux", &state.flux.to_string());
                            for i in (0..8).rev() {
                                let tok = format!("$arg{i}");
                                if out.contains(&tok) {
                                    let rep = match event_args.get(i) {
                                        Some(J::String(t)) => t.clone(),
                                        Some(v) => v.to_string(),
                                        None => String::new(),
                                    };
                                    out = out.replace(&tok, &rep);
                                }
                            }
                            return json!(out);
                        }
                        template.clone()
                    }
                }
            }
            _ => template.clone(),
        }
    }
}

impl WorldState {
    pub fn from_catalog(cat: &Catalog) -> Self {
        Self {
            inventory: cat.initial_inventory.clone(),
            equipped: cat.initial_equipment.clone(),
            quest_progress: 0,
            selected_item: None,
            flux: 5000,
            sold_listings: BTreeSet::new(),
        }
    }

    pub fn to_json(&self) -> J {
        let mut inv = serde_json::Map::new();
        for (slot, (id, qty)) in &self.inventory {
            inv.insert(slot.to_string(), json!([id, qty]));
        }
        let mut eq = serde_json::Map::new();
        for (slot, id) in &self.equipped {
            eq.insert(slot.clone(), json!(id));
        }
        json!({
            "inventory": inv,
            "equipped": eq,
            "questProgress": self.quest_progress,
            "selectedItem": self.selected_item,
            "flux": self.flux,
            "soldListings": self.sold_listings,
        })
    }

    pub fn from_json(v: &J, cat: &Catalog) -> Self {
        let mut state = Self::from_catalog(cat);
        let Some(obj) = v.as_object() else {
            return state;
        };
        if let Some(inv_obj) = obj.get("inventory").and_then(J::as_object) {
            let mut parsed = BTreeMap::new();
            for (k, val) in inv_obj.iter().take(150) {
                let Ok(slot) = k.parse::<usize>() else {
                    continue;
                };
                if slot >= 150 {
                    continue;
                }
                let Some(arr) = val.as_array() else {
                    continue;
                };
                if arr.len() != 2 {
                    continue;
                }
                let Some(id) = arr[0].as_str() else {
                    continue;
                };
                if cat.by_id(id).is_none() {
                    continue;
                }
                let qty = arr[1].as_u64().unwrap_or(1).clamp(1, 999_999) as u32;
                parsed.insert(slot, (id.to_owned(), qty));
            }
            if !parsed.is_empty() {
                state.inventory = parsed;
            }
        }
        if let Some(eq_obj) = obj.get("equipped").and_then(J::as_object) {
            state.equipped.clear();
            for (slot, val) in eq_obj.iter().take(16) {
                if !matches!(slot.as_str(), "weapon" | "hat" | "face") {
                    continue;
                }
                if let Some(id) = val.as_str() {
                    if cat
                        .by_id(id)
                        .is_some_and(|it| it.equip_slot.as_deref() == Some(slot.as_str()))
                    {
                        state.equipped.insert(slot.clone(), id.to_owned());
                    }
                }
            }
        }
        if let Some(q) = obj.get("questProgress").and_then(J::as_u64) {
            state.quest_progress = (q as usize).min(10);
        }
        if let Some(sel) = obj.get("selectedItem").and_then(J::as_str) {
            if cat.by_id(sel).is_some() {
                state.selected_item = Some(sel.to_owned());
            }
        }
        if let Some(ids) = obj.get("soldListings").and_then(J::as_array) {
            for id in ids.iter().take(cat.initial_market.len()).filter_map(J::as_u64) {
                if cat.initial_market.iter().any(|listing| listing.id as u64 == id) {
                    state.sold_listings.insert(id as usize);
                }
            }
        }
        if let Some(f) = obj.get("flux").and_then(J::as_u64) {
            state.flux = f.min(999_999_999);
        }
        state
    }

    pub fn swap_slots(&mut self, from: usize, to: usize) -> bool {
        if from == to || from >= 150 || to >= 150 {
            return false;
        }
        let a = self.inventory.remove(&from);
        let b = self.inventory.remove(&to);
        if a.is_none() && b.is_none() {
            return false;
        }
        if let Some(item_a) = a {
            self.inventory.insert(to, item_a);
        }
        if let Some(item_b) = b {
            self.inventory.insert(from, item_b);
        }
        true
    }

    pub fn cycle_equip(&mut self, slot: &str, cat: &Catalog) -> Option<String> {
        let options = cat.equip_options(slot);
        if options.is_empty() {
            return None;
        }
        let next = match self.equipped.get(slot).map(String::as_str) {
            None => Some(options[0].id.clone()),
            Some(current) => {
                let idx = options.iter().position(|it| it.id == current);
                match idx {
                    Some(i) if i + 1 < options.len() => Some(options[i + 1].id.clone()),
                    _ => None,
                }
            }
        };
        if let Some(ref id) = next {
            self.equipped.insert(slot.to_owned(), id.clone());
        } else {
            self.equipped.remove(slot);
        }
        next
    }

    pub fn add_item(&mut self, item_id: &str, qty: u32, cat: &Catalog) -> Option<usize> {
        let item = cat.by_id(item_id)?;
        let qty = qty.max(1);
        if item.equip_slot.is_none() {
            if let Some((&slot, entry)) = self
                .inventory
                .iter_mut()
                .find(|(_, (id, _))| id == item_id)
            {
                entry.1 = entry.1.checked_add(qty).filter(|&n| n <= 999_999)?;
                return Some(slot);
            }
        }
        for slot in 0..150usize {
            if let std::collections::btree_map::Entry::Vacant(e) = self.inventory.entry(slot) {
                e.insert((item_id.to_owned(), qty));
                return Some(slot);
            }
        }
        None
    }

    pub fn item_qty(&self, item_id: &str) -> u32 {
        self.inventory
            .values()
            .filter(|(id, _)| id == item_id)
            .fold(0u32, |acc, (_, q)| acc.saturating_add(*q))
    }

    pub fn remove_item(&mut self, item_id: &str, qty: u32) -> bool {
        if qty == 0 || self.item_qty(item_id) < qty {
            return false;
        }
        let mut remaining = qty;
        let slots: Vec<usize> = self
            .inventory
            .iter()
            .filter(|(_, (id, _))| id == item_id)
            .map(|(s, _)| *s)
            .collect();
        for slot in slots {
            if remaining == 0 {
                break;
            }
            if let Some(entry) = self.inventory.get_mut(&slot) {
                if entry.1 <= remaining {
                    remaining -= entry.1;
                    self.inventory.remove(&slot);
                } else {
                    entry.1 -= remaining;
                    remaining = 0;
                }
            }
        }
        true
    }

    pub fn equip_item(&mut self, item_id: &str, cat: &Catalog) -> Option<String> {
        let item = cat.by_id(item_id)?;
        let slot = item.equip_slot.as_deref()?;
        self.equipped.insert(slot.to_owned(), item_id.to_owned());
        self.selected_item = Some(item_id.to_owned());
        Some(slot.to_owned())
    }

    pub fn buy_listing(
        &mut self,
        listing_id: usize,
        cat: &Catalog,
    ) -> Option<(usize, String, u32, u64)> {
        let listing = cat.initial_market.iter().find(|l| l.id == listing_id)?;
        if self.flux < listing.price || self.sold_listings.contains(&listing_id) {
            return None;
        }
        let slot = self.add_item(&listing.item_id, listing.qty, cat)?;
        self.sold_listings.insert(listing_id);
        self.flux -= listing.price;
        self.selected_item = Some(listing.item_id.clone());
        let new_qty = self.inventory.get(&slot).map_or(listing.qty, |(_, q)| *q);
        Some((slot, listing.item_id.clone(), new_qty, self.flux))
    }

    pub fn equip_from_inventory(&mut self, slot: usize, cat: &Catalog) -> Option<(String, String)> {
        let (item_id, _) = self.inventory.get(&slot)?.clone();
        let item = cat.by_id(&item_id)?;
        let equip_slot = item.equip_slot.clone()?;
        self.equipped.insert(equip_slot.clone(), item_id.clone());
        self.selected_item = Some(item_id.clone());
        Some((equip_slot, item_id))
    }

    pub fn sort_bag(&mut self, first: usize, cat: &Catalog) -> bool {
        if first >= 150 || first % 50 != 0 {
            return false;
        }
        let keys: Vec<usize> = self
            .inventory
            .keys()
            .copied()
            .filter(|&s| s >= first && s < first + 50)
            .collect();
        if keys.is_empty() {
            return false;
        }
        let mut items: Vec<(String, u32)> = keys
            .iter()
            .filter_map(|k| self.inventory.remove(k))
            .collect();
        items.sort_by_key(|(id, _)| {
            let it = cat.by_id(id);
            (
                std::cmp::Reverse(it.map_or(0, |x| x.rarity)),
                it.map_or(usize::MAX, |x| x.code),
                id.clone(),
            )
        });
        for (offset, entry) in items.into_iter().enumerate() {
            self.inventory.insert(first + offset, entry);
        }
        true
    }

    pub fn claim_quest_reward(&mut self, cat: &Catalog) -> bool {
        self.flux = self.flux.saturating_add(500).min(999_999_999);
        self.add_item("crystal", 10, cat).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_locale() -> LocaleMap {
        LocaleMap::from_json(&json!({
            "en": {
                "$prefabs_item_crafting_flux_item_name": "Flux",
                "$prefabs_item_crafting_pearl_item_name": "Pearl of Wisdom",
                "$Rarity_Uncommon": "Uncommon",
                "$Rarity_Crystal": "Crystal",
                "$prefabs_loot_Weapon_Melee_equipment_weapon_1h_sword_geode_name": "Howlug Handler Blade",
                "$Stat_PowerRank": "Power Rank"
            },
            "active": {
                "$prefabs_item_crafting_flux_item_name": "原晶",
                "$prefabs_item_crafting_pearl_item_name": "智慧珍珠",
                "$Rarity_Uncommon": "罕见",
                "$Stat_PowerRank": "战斗力"
            }
        }))
    }

    #[test]
    fn catalog_loads_and_validates_all_16_items() {
        let cat = catalog();
        assert_eq!(cat.version, 1);
        assert_eq!(cat.items.len(), 28);
        assert_eq!(cat.by_code(0).unwrap().id, "flux");
        assert_eq!(cat.by_code(4).unwrap().id, "sword_crystal");
        assert!(cat.uses_icons("inventory"));
        assert!(!cat.uses_icons("chat"));
        assert_eq!(cat.initial_market.len(), 37);
        assert!(cat.locale_keys().contains("$prefabs_item_crafting_flux_item_name"));
        assert!(cat.locale_keys().contains("$Rarity_Crystal"));
        assert!(cat.locale_keys().contains("$Stat_PowerRank"));
    }

    #[test]
    fn missing_locale_never_invents_item_text() {
        let cat = catalog();
        let loc = LocaleMap::default();
        let sword = cat.by_id("sword_crystal").unwrap();
        let (name, rarity, _, desc, stats) = cat.tooltip_fields(sword, &loc);
        assert!(name.is_empty() && rarity.is_empty() && desc.is_empty() && stats.is_empty());
        assert!(cat.filter_market(&cat.initial_market, None, "rarity:crystal", false, &loc).is_empty());
    }

    #[test]
    fn locale_map_prefers_official_active_then_en() {
        let cat = catalog();
        let loc = mock_locale();
        let flux = cat.by_id("flux").unwrap();
        assert_eq!(cat.item_name(flux, &loc), "原晶");
        assert_eq!(cat.rarity_label(flux, &loc), "罕见");
        let sword = cat.by_id("sword_crystal").unwrap();
        assert_eq!(cat.item_name(sword, &loc), "Howlug Handler Blade");
        assert_eq!(cat.rarity_label(sword, &loc), "Crystal");
        let (_, _, _, _, stats) = cat.tooltip_fields(sword, &loc);
        assert!(stats.contains("战斗力 +750"));
    }

    #[test]
    fn equipment_stat_calculation_matches_catalog() {
        let cat = catalog();
        let mut world = WorldState::from_catalog(cat);
        let base = cat.calc_stats(&world.equipped);
        assert_eq!((base.power_rank, base.health), (12500, 42000));
        assert_eq!(world.cycle_equip("weapon", cat).as_deref(), Some("sword_crystal"));
        let w = cat.calc_stats(&world.equipped);
        assert_eq!((w.power_rank, w.health), (13250, 43800));
        assert_eq!(world.cycle_equip("hat", cat).as_deref(), Some("hat_party"));
        assert_eq!(world.cycle_equip("face", cat).as_deref(), Some("face_clubit"));
        let full = cat.calc_stats(&world.equipped);
        assert_eq!((full.power_rank, full.health), (14400, 48400));
    }

    #[test]
    fn inventory_drag_drop_swaps_and_moves_slots() {
        let cat = catalog();
        let mut world = WorldState::from_catalog(cat);
        assert!(world.swap_slots(0, 1));
        assert_eq!(world.inventory[&0].0, "crystal");
        assert_eq!(world.inventory[&1].0, "flux");
        assert!(world.swap_slots(0, 20));
        assert!(!world.inventory.contains_key(&0));
        assert_eq!(world.inventory[&20].0, "crystal");
        assert!(!world.swap_slots(99, 98));
        assert!(!world.swap_slots(1, 1));
        assert!(!world.swap_slots(1, 150));
    }

    #[test]
    fn market_filters_by_official_locale_category_rarity_and_sort() {
        let cat = catalog();
        let loc = mock_locale();
        assert_eq!(
            cat.filter_market(&cat.initial_market, None, "", false, &loc)
                .len(),
            cat.initial_market.len()
        );
        assert_eq!(
            cat.filter_market(&cat.initial_market, None, "原晶", false, &loc)
                .len(),
            5
        );
        assert_eq!(
            cat.filter_market(&cat.initial_market, Some(2), "", false, &loc)
                .len(),
            17
        );
        assert_eq!(
            cat.filter_market(&cat.initial_market, None, "rarity:crystal", false, &loc)
                .len(),
            5
        );
        let desc = cat.filter_market(&cat.initial_market, None, "", true, &loc);
        assert!(desc[0].price > desc[desc.len() - 1].price);
        assert_eq!(desc[0].id, 36);
    }

    #[test]
    fn world_state_json_roundtrip_and_sanitization() {
        let cat = catalog();
        let mut world = WorldState::from_catalog(cat);
        world.equipped.insert("weapon".into(), "sword_crystal".into());
        world.quest_progress = 7;
        world.selected_item = Some("pearl".into());
        let encoded = world.to_json();
        let decoded = WorldState::from_json(&encoded, cat);
        assert_eq!(decoded, world);

        let dirty = json!({
            "inventory": {"999": ["flux", 1], "0": ["unknown_item", 5]},
            "equipped": {"weapon": "hat_party", "bogus": "sword_crystal"},
            "questProgress": 99,
            "selectedItem": "no_such_item"
        });
        let safe = WorldState::from_json(&dirty, cat);
        assert!(safe.equipped.is_empty());
        assert_eq!(safe.quest_progress, 10);
        assert!(safe.selected_item.is_none());
        assert!(!safe.inventory.is_empty());
    }

    #[test]
    fn purchase_is_atomic_and_sold_ids_survive_world_transfer() {
        let cat = catalog();
        let mut world = WorldState::from_catalog(cat);
        let old = world.to_json();
        world.buy_listing(25, cat).unwrap();
        let mut loaded = WorldState::from_json(&world.to_json(), cat);
        assert_eq!(loaded, world);
        assert!(loaded.buy_listing(25, cat).is_none());
        assert_eq!(loaded, world);
        let mut legacy = old;
        legacy.as_object_mut().unwrap().remove("soldListings");
        assert_eq!(WorldState::from_json(&legacy, cat), WorldState::from_catalog(cat));

        for (balance, qty) in [(724, 24), (5000, 999_999)] {
            let mut state = WorldState::from_catalog(cat);
            state.flux = balance;
            state.inventory.get_mut(&54).unwrap().1 = qty;
            let before = state.clone();
            assert!(state.buy_listing(25, cat).is_none());
            assert_eq!(state, before);
        }
    }

    #[test]
    fn buy_equip_sort_and_quest_reward_closed_loop() {
        let cat = catalog();
        let mut world = WorldState::from_catalog(cat);
        // Buy pearl listing #2 (qty 1, price 150) -> stacks onto slot 50 (15 -> 16)
        let (slot, item_id, qty, flux) = world.buy_listing(2, cat).expect("buy pearl");
        assert_eq!((slot, item_id.as_str(), qty, flux), (50, "pearl", 16, 4850));
        // Insufficient flux rejected
        world.flux = 10;
        assert!(world.buy_listing(3, cat).is_none());
        // Equip weapon directly from bag slot 4 (sword_ace)
        let (eq_slot, eq_id) = world.equip_from_inventory(4, cat).expect("equip sword_ace");
        assert_eq!((eq_slot.as_str(), eq_id.as_str()), ("weapon", "sword_ace"));
        assert_eq!(cat.calc_stats(&world.equipped).power_rank, 13900);
        // Sort bag 0 packs highest rarity first
        assert!(world.sort_bag(0, cat));
        assert_eq!(world.inventory[&0].0, "sword_ace");
        // Quest reward grants 500 flux + 10 crystal
        assert!(world.claim_quest_reward(cat));
        assert_eq!(world.flux, 510);
    }

    #[test]
    fn scene_event_when_args_and_templates_expand() {
        let cat = catalog();
        let loc = mock_locale();
        let mut world = WorldState::from_catalog(cat);
        world.equipped.insert("weapon".into(), "sword_crystal".into());
        world.selected_item = Some("flux".into());
        let rule = SceneEventRule {
            scene: "test".into(),
            event: "Ping".into(),
            calls_once_per_invoke: false,
            when_args: Some(vec![json!("ok"), J::Null]),
            state_update: None,
            calls: vec![],
            return_value: None,
        };
        assert!(Catalog::match_rule_args(&rule, &[json!("ok"), json!(42)]));
        assert!(!Catalog::match_rule_args(&rule, &[json!("no"), json!(42)]));
        let expanded = cat.expand_args(
            &json!(["$arg1", "$flux", "$powerRank", "$selectedItemName"]),
            &[json!("ok"), json!(99)],
            &world,
            &loc,
        );
        assert_eq!(expanded, json!([99, 5000, 13250, "原晶"]));
        let interp = cat.expand_args(
            &json!(["PR:$powerRank", "Flux:$flux"]),
            &[],
            &world,
            &loc,
        );
        assert_eq!(interp, json!(["PR:13250", "Flux:5000"]));
    }

    #[test]
    fn parse_scene_events_validates_and_rejects_bad_input() {
        let valid = json!([
            {
                "scene": "*",
                "event": "RequestRedraw",
                "stateUpdate": {"addFlux": 250},
                "calls": [{"name": "setDamageText", "args": ["PR:$powerRank", 16777215]}]
            }
        ]);
        let rules = parse_scene_events(&valid).expect("valid rules");
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].scene, "*");
        assert!(parse_scene_events(&json!([{"scene":"a","event":"b","calls":[],"bad":1}])).is_err());
        assert!(parse_scene_events(&json!([{"scene":"a","event":"b","calls":"nope"}])).is_err());
        let too_many: Vec<J> = (0..129)
            .map(|_| json!({"scene":"a","event":"b","calls":[]}))
            .collect();
        assert!(parse_scene_events(&J::Array(too_many)).is_err());
    }

    #[test]
    fn parse_scene_events_extended_actions_and_return_value() {
        let valid = json!([
            {
                "scene": "dpsui",
                "event": "RequestRedraw",
                "stateUpdate": {
                    "giveItem": "pearl",
                    "consumeItem": {"item": "crystal", "qty": 4},
                    "equipItem": "sword_ace",
                    "unequipSlot": "hat",
                    "resetWorld": false
                },
                "calls": [{"name": "setDamageText", "args": ["$itemName:pearl:$itemQty:pearl"]}],
                "returnValue": "$powerRank"
            }
        ]);
        let rules = parse_scene_events(&valid).expect("valid extended rules");
        let su = rules[0].state_update.as_ref().unwrap();
        assert_eq!(su.give_item.as_ref().unwrap(), &("pearl".into(), 1));
        assert_eq!(su.consume_item.as_ref().unwrap(), &("crystal".into(), 4));
        assert_eq!(su.equip_item.as_deref(), Some("sword_ace"));
        assert_eq!(su.unequip_slot.as_deref(), Some("hat"));
        assert!(!su.reset_world);
        assert_eq!(rules[0].return_value, Some(json!("$powerRank")));

        assert!(parse_scene_events(&json!([{
            "scene": "a", "event": "b",
            "stateUpdate": {"unequipSlot": "boots"},
            "calls": []
        }])).is_err());
        assert!(parse_scene_events(&json!([{
            "scene": "a", "event": "b",
            "stateUpdate": {"giveItem": {"item": "pearl", "qty": 0}},
            "calls": []
        }])).is_err());
        assert!(parse_scene_events(&json!([{
            "scene": "a", "event": "b",
            "calls": [],
            "returnValue": {"$iggy": "bogus"}
        }])).is_err());
    }

    #[test]
    fn expand_args_supports_equipment_inventory_and_item_lookups() {
        let cat = catalog();
        let loc = mock_locale();
        let mut world = WorldState::from_catalog(cat);
        assert!(world.remove_item("crystal", 8));
        assert_eq!(world.item_qty("crystal"), 40);
        assert!(!world.remove_item("crystal", 999));
        assert_eq!(world.item_qty("crystal"), 40);
        assert_eq!(world.equip_item("sword_crystal", cat).as_deref(), Some("weapon"));
        let exact = cat.expand_args(
            &json!(["$equippedWeapon", "$inventoryCount", "$itemName:pearl", "$itemQty:pearl"]),
            &[],
            &world,
            &loc,
        );
        assert_eq!(exact, json!(["Howlug Handler Blade", 25, "智慧珍珠", 15]));
        let interp = cat.expand_args(
            &json!(["W:$equippedWeapon", "Inv:$inventoryCount", "$itemName:pearl:$itemQty:pearl"]),
            &[],
            &world,
            &loc,
        );
        assert_eq!(
            interp,
            json!(["W:Howlug Handler Blade", "Inv:25", "智慧珍珠:15"])
        );
    }
}
