//! The player thread drains this queue only after an EI call returns.
use super::{json, VecDeque, J};
const NAMES: [&str; 5] = ["Flux", "Crystal", "Pearl", "Clubit", "Sword"];
#[derive(Default)]
pub(super) struct World {
    pub scene: &'static str,
    pub pending: VecDeque<J>,
    query: String,
    sort: bool,
    hits: Option<Vec<usize>>,
    quest: usize,
    equipped: bool,
    last_slot: Option<usize>,
}

impl World {
    fn push(&mut self, name: &str, args: J) {
        if self.pending.len() < 64 {
            self.pending
                .push_back(json!({"name":name,"args":args,"dynamic":true}));
        }
    }
    pub fn event(&mut self, name: &str, args: &[J]) -> Option<J> {
        let arg = |i: usize| args.get(i).unwrap_or(&J::Null);
        let index = |i: usize| arg(i).as_f64().unwrap_or(0.).max(0.) as usize;
        match (self.scene, name) {
            ("pvpscorecard", "RequestRewards") => {
                self.push("setRewardInfo", json!([1, 2, 3, 5, 0, 0]))
            }
            ("marketplace", "OnSaveFilters") => {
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
                let mut ids: Vec<_> = (0..25usize)
                    .filter(|id| {
                        let i = *id % 5;
                        format!(
                            "{} {}",
                            NAMES[i],
                            ["助熔剂", "水晶", "珍珠", "公会币", "剑"][i]
                        )
                        .to_lowercase()
                        .contains(&self.query)
                    })
                    .collect();
                if self.sort {
                    ids.reverse();
                }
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
                for &id in ids.get(start..end).unwrap_or_default() {
                    let item = NAMES[id % 5];
                    self.push(
                        "addListing",
                        json!([
                            id.to_string(),
                            item,
                            1 + id / 5,
                            0,
                            100 + 25 * id,
                            "",
                            "Local",
                            format!("#{}", id + 1)
                        ]),
                    );
                }
            }
            ("marketplace", "Local.SelectListing") => {
                let id = arg(0).as_str()?.parse::<usize>().ok()?;
                self.push("setSearchString", json!([NAMES[id % 5]]));
            }
            ("inventory", "SetShownSlots") => {
                let first = index(0);
                if first >= 150 || first % 50 != 0 {
                    return None;
                }
                self.pending.retain(|c| c["name"] != "setSlot");
                for i in 0..2 {
                    let k = (first / 50 * 2 + i) % 5;
                    self.push(
                        "setSlot",
                        json!([
                            first + i,
                            NAMES[k],
                            "",
                            ([1250, 48, 15, 90, 1][k]),
                            k + 1,
                            true,
                            0,
                            true,
                            1
                        ]),
                    );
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
                let item = if slot % 50 < 2 {
                    NAMES[(slot / 50 * 2 + slot % 50) % 5]
                } else {
                    "Empty"
                };
                if let Some(last) = self.last_slot.replace(slot) {
                    self.push("unhighlightSlot", json!([last]));
                }
                self.push("highlightSlot", json!([slot]));
                self.push("setWindowName", json!([format!("{} · {}", slot + 1, item)]));
            }
            ("inventory", "OnTabClicked") => {
                self.push("setWindowName", json!([arg(0).as_str().unwrap_or("Bag")]));
            }
            ("charsheet", "Local.Character" | "OnShowTab" | "OnShowStats") => {
                if name == "Local.Character" && arg(0) == true {
                    self.equipped = !self.equipped;
                }
                let power = if self.equipped { "13250" } else { "12500" };
                self.push("updateStat", json!([0, power, "", false]));
                self.push(
                    "updateStat",
                    json!([1, if self.equipped { "43800" } else { "42000" }, "", false]),
                );
                self.push("setName", json!([format!("TrovePal · {power}")]));
            }
            ("tinyquestui", "Local.Quest" | "OnClaimAllQuest" | "OnClaimRewards") => {
                self.quest = match self.quest {
                    0 => 7,
                    10 => 1,
                    n => n + 1,
                };
                let progress = self.quest;
                self.push("setProgress", json!([0, 0, progress, 10]));
                self.push("setProgressText", json!([0, 0, format!("{progress} / 10")]));
                self.push("setClaimVisible", json!([0, 0, progress == 10]));
            }
            _ => return None,
        }
        Some(json!({"$iggy":"undefined"}))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filter_page_and_reset() {
        let mut host = World {
            scene: "marketplace",
            ..Default::default()
        };
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(12), json!(23)]);
        assert_eq!(host.pending.len(), 13);
        assert_eq!(host.pending[1]["args"][0], "12");
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("水晶")]);
        host.event("OnSearch", &[]);
        host.event("GetListingsRange", &[json!(0), json!(11)]);
        assert_eq!(host.pending.len(), 6);
        assert!(host
            .pending
            .iter()
            .skip(1)
            .all(|q| q["args"][1] == "Crystal"));
        host.event("OnSaveFilters", &[json!(0), json!(1), json!("missing")]);
        host.event("OnSearch", &[]);
        assert_eq!(host.pending.len(), 1);
        assert_eq!(host.pending[0]["args"][0], 0);
    }
}
