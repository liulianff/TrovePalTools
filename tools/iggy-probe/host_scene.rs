//! Optional AppContainer fixture. Match original bytes before adding a component.

use swfdec_core::{
    container::Compression,
    swf::Swf,
    tags::{code, Tag},
};

pub(super) fn identify(bytes: &[u8]) -> Option<&'static str> {
    if !crate::sandbox::restricted() {
        return None;
    }
    scene_for_hash(&super::super::embedded::hash(bytes))
}

pub(crate) fn scene_for_hash(sha: &str) -> Option<&'static str> {
    Some(match sha {
        "30FBAA3FD5208DAF0CC2906AE52C446C27B2F4143AEC7D4A539ACBA55F3D261F" => "tooltip",
        "537BCD47B07D3D0F1759E4D808D8EFFBEDAB7A92DE58E8DCE3EC3D114BE58D96" => "worldtooltip",
        "16F647E4F09EEE2666308FCAF01585A547FAE54870E545D9F0E8DCFE737BAAB6" => "draghost",
        "0FCCA71B57861861544003AA6368D77E7C873A75508FBDC865E24D0D9B3F7FEB" => "reticle",
        "9C89EDB0F66CB01E2EC7347531A4BF164B434D661FE0872AAD0F3FA22161DACC" => "progression",
        "9E570BD7050E0D91B526B4B569D4DAFAB7B1B29326605C12F67FDAE421C5A656" => "inventory",
        "989E5DA7B381A0537ACD5F80D556CDC1BFCF7D481C7D0C1EDD7F19F12CCEA820" => "pressstart",
        "A855128633E6A020CD55562706A084033FD7DC3EC0C8D441B386CC43CA4D77A3" => "npcstore",
        "E7964C59BB599BF9EE14F9804DC39FA03C0A559CCD15F7C2E25571310F2FE191" => "eulaui",
        "218A65C7AB1136085C026830B3BFF08669A804B774BBDD25FC677AEC76EE79F5" => "forge",
        "B3FE5A1BF5443F29844932845941A22491203700802C58C5B533D0FADA94ABAE" => "escapewindow",
        "38B8D93616830C49BC9DF3932D40F611B5729E8A23EE9DF6E9B08E4AB67AD587" => "marketplace",
        "2653C43DC6BF516024FF12354A326BAC7EB01D743FB00D8489495167591FCA4B" => "charsheet",
        "6181E41F2769768B8EE47266137774B3F9F05F7E597063E2412CC3A4E9B641AB" => "tinyquestui",
        "35DB3F38C1949083AEE5A89803F1C189BAF430F2AEC0AB966D2AEA8AF41AF13D" => {
            "communityleaderboard"
        }
        "E9DE22DAF6D761F06DD07C3CD7A2F27BA9B9E17FD020156A5109C7F9DDF35B50" => "crafting",
        "42200446B364AC0F9D8A53DC09DDC43AA332FF0794D9527336C88556DFF0CAF9" => "credits",
        "D0EDC8E66155A34F3A44DA1E0482B4F86A8F7B5BF6FE9B75D2831DDB01B45A18" => "delveselectorui",
        "34C08B2A08AE68C74F7E5DAC117EFB2A08B9650E3E405631F8FD38D52C0C73BA" => "dropprompt",
        "50A8FF8B4B1360D60B5701C7A9FAF3666FCF23C1ED42C676E1B654503DC656EC" => "friendslist",
        "2A5C917A262E04A82FA7BF081B425ABE2371FEC0DDD883F05BE11BAE4C706BC6" => "hotbar",
        "7B40D48BA26286BA8CB754B3872970ACF7C39C5A0A3ED4C748A034F545DA4839" => "kiwistore",
        "EAE0483E8B78AA3740C608202C3E6631F9EB54E376D38E896839772D524D83D4" => "likedworlds",
        "7B2AB918CDEA7D60072DE886A1AD2CA8873FCB1D7FD24470C144BEF5879778E3" => "modloader",
        "59BF86CD4C8C00D7E3785B0E9A7D3A943B4A9493A155E9977DB3AEC7F1D57C0D" => "moduleloadout",
        "77D259EEE575FFECB5ED2F0AD2A450C6C3FEECFEE57BCAE38CA6EB01AD808329" => "recipeconsumeprompt",
        "2BDC18515DEFA15B4574715E5D71648D8C675FC0432AE5F7E9103528ED56B9B9" => "royalescorecard",
        "F262E613A3C618826CAAFC7E578FCA4395D72B9B109726DBF8B635742D9F8455" => "settings",
        "FEB60C6FB88280CCFAFDD939F703A164F757E2A99F5331C3980EBFC125716A76" => "tinyquestofferui",
        "7C6624C5268DE7B736011AB5CF34656CDB3406EE11DA3F7AAF5BECA71E01968B" => "trade",
        "AAEA23ED97AB6D69F921B51EAC9202850DD76395B588BAAB75FB6EEFFE641EA1" => "accountlinking",
        "7601710B9223626734DCC4A602687FBC799CA1893A69FD0E402D1776E8C95622" => "pvpscorecard",
        _ => return None,
    })
}
fn tag(code: u16, body: Vec<u8>) -> Tag {
    Tag {
        code,
        body,
        long_header: false,
        offset: 0,
        edited_body: None,
        sprite: None,
        error: None,
        declared_len: None,
    }
}

pub(super) fn prepare(bytes: &[u8], scene: &str, icons: &str) -> Result<Vec<u8>, String> {
    let mut swf = Swf::parse(bytes).map_err(|e| e.to_string())?;
    if matches!(scene, "delveselectorui" | "pvpscorecard") {
        fix_declarations(&mut swf.timeline.tags, scene)?;
    }
    let mut hidden = vec![];
    let version = swf.header.version;
    let tags = &mut swf.timeline.tags;
    adapt_timeline(tags, version, scene, 0, &mut hidden)?;
    if matches!(
        scene,
        "accountlinking"
            | "marketplace"
            | "friendslist"
            | "credits"
            | "delveselectorui"
            | "dropprompt"
            | "likedworlds"
            | "recipeconsumeprompt"
            | "modloader"
            | "pressstart"
            | "trade"
            | "crafting"
    ) {
        let at = tags
            .iter()
            .position(|t| t.code == 39 || t.code == 1)
            .ok_or("timeline")?;
        tags.insert(at, tag(39, vec![253, 15, 1, 0, 64, 0, 0, 0]));
        tags.insert(at, tag(37, vec![252, 15, 8, 0, 0, 0, 0]));
    }
    let helper = Swf::parse(include_bytes!("TrovePalHostScene.swf")).map_err(|e| e.to_string())?;
    let mut abc = helper
        .timeline
        .tags
        .into_iter()
        .find(|t| t.code == code::DO_ABC2)
        .ok_or("scene ABC")?;
    if !icons.is_empty() || !hidden.is_empty() {
        let start = 5 + abc.body[4..]
            .iter()
            .position(|b| *b == 0)
            .ok_or("helper name")?;
        let mut data = swfdec_abc::Abc::parse(&abc.body[start..]).map_err(|e| e.to_string())?;
        let key = data
            .pool
            .strings
            .iter_mut()
            .find(|s| s.as_str() == "TROVEPAL_LOCAL_ICONS")
            .ok_or("icon data")?;
        *key = icons.to_owned();
        if let Some(key) = data
            .pool
            .strings
            .iter_mut()
            .find(|s| s.as_str() == "TROVEPAL_HIDDEN")
        {
            *key = hidden.join("|");
        }
        let mut bytes = abc.body[..start].to_vec();
        bytes.extend(data.serialize());
        abc.edited_body = Some(bytes);
    }
    let mut additions = vec![];
    if scene == "draghost" {
        // The original 1x1 drag viewport clips the entire 40px icon.
        // RECT (0,960,0,960) in twips. Preserve frame rate and count.
        let rect_bytes = (5 + 4 * usize::from(swf.movie_header_raw[0] >> 3)).div_ceil(8);
        swf.movie_header_raw
            .splice(..rect_bytes, [88, 0, 120, 0, 1, 224, 0]);
        // Only the drag host movie references this bitmap provider.
        let mut changed = false;
        for t in tags
            .iter_mut()
            .filter(|t| matches!(t.code, code::DO_ABC | code::DO_ABC2))
        {
            let start = if t.code == code::DO_ABC {
                0
            } else {
                5 + t.body[4..].iter().position(|b| *b == 0).ok_or("abc name")?
            };
            let mut data = swfdec_abc::Abc::parse(&t.body[start..]).map_err(|e| e.to_string())?;
            for s in &mut data.pool.strings {
                if s == "IggyFunctions" {
                    *s = "TrovePalHostScene".into();
                    changed = true;
                }
            }
            let mut body = t.body[..start].to_vec();
            body.extend(data.serialize());
            t.edited_body = Some(body);
        }
        if !changed {
            return Err("bitmap provider".into());
        }
        let i = tags
            .iter()
            .position(|t| matches!(t.code, code::DO_ABC | code::DO_ABC2))
            .ok_or("ABC")?;
        tags.insert(i, abc);
    } else {
        let id: u16 = match scene {
            "reticle" => 11,
            "progression" => {
                // Meter 128 has a declared reset button slot but no placed instance.
                let i = tags
                    .iter()
                    .position(|t| t.code == 39 && t.body.starts_with(&[128, 0]))
                    .ok_or("meter")?;
                let sprite = tags[i].sprite.as_mut().ok_or("meter tags")?;
                let mut button = vec![0x26, 50, 0, 147, 0, 0];
                button.extend_from_slice(b"m_resetBtn\0");
                sprite.tags.insert(0, tag(26, button));
                let meter = tags.remove(i);
                let after = tags
                    .iter()
                    .position(|t| t.code == 39 && t.body.starts_with(&[147, 0]))
                    .ok_or("button")?;
                tags.insert(after + 1, meter);
                128
            }
            _ => {
                // Empty one-frame DefineSprite linked to our local setup class.
                additions.push(abc);
                additions.push(tag(39, vec![254, 15, 1, 0, 64, 0, 0, 0]));
                let mut link = vec![1, 0, 254, 15];
                link.extend_from_slice(b"TrovePalHostScene\0");
                additions.push(tag(76, link));
                4094
            }
        };
        let mut place = vec![0x26, 254, 15];
        place.extend(id.to_le_bytes());
        place.push(0);
        place.extend_from_slice(scene.as_bytes());
        place.push(0);
        additions.push(tag(26, place));
        let i = tags
            .iter()
            .position(|t| t.code == code::SHOW_FRAME)
            .ok_or("show frame")?;
        tags.splice(i..i, additions);
    }
    swf.save(Compression::None).map_err(|e| e.to_string())
}

// Exact-hash, PC-layout fixes only. Preserve original instance IDs and timeline.
// Recreate missing named slots accessed during construction before console frames.
fn adapt_timeline(
    tags: &mut Vec<Tag>,
    version: u8,
    scene: &str,
    id: u16,
    hidden: &mut Vec<String>,
) -> Result<(), String> {
    for t in tags.iter_mut() {
        if let Some(sprite) = &mut t.sprite {
            let child = u16::from_le_bytes([t.body[0], t.body[1]]);
            adapt_timeline(&mut sprite.tags, version, scene, child, hidden)?;
        }
        if t.code == 70 && t.body[1] & 32 != 0 && t.body[1] & 0xc0 == 0 && t.body[0] & 128 == 0 {
            let po = swfdec_core::placeobject::decode_place_tag(t.code, &t.body, version)
                .map_err(|e| e.to_string())?;
            let mut body = t.body.clone();
            if po.visible != body.pop() {
                return Err("unexpected visibility layout".into());
            }
            body[1] &= !32;
            if po.visible == Some(0) {
                let name = if let Some(name) = po.name {
                    name
                } else {
                    if body[1] != 8 || body[0] != 12 {
                        return Err("anonymous placement".into());
                    }
                    let local = format!("tp_hidden_{}", po.depth);
                    body[0] |= 32;
                    body.extend_from_slice(local.as_bytes());
                    body.push(0);
                    local
                };
                hidden.push(name);
            } else if scene != "royalescorecard" {
                return Err("visibility transition".into());
            }
            t.edited_body = Some(body);
        }
    }
    if scene == "marketplace" && id == 322 {
        // Both translator and frame scripts access the opposite tab's fields.
        // Create invisible stand-ins only for the duration of the missing frame.
        let frames: [&[&str]; 2] = [
            &[
                "marketplaceComparisonTitle",
                "marketplaceSellPriceTotal",
                "marketplaceSellPriceIndividual",
                "marketplaceOr",
                "unitText",
                "marketplaceSellHeader",
                "marketplaceInstructionsHeader",
                "itemNameHighlight",
                "itemFilterMCHighlight",
            ],
            &[
                "marketplaceBrowseHeader",
                "marketplaceItemType",
                "marketplaceItemName",
                "sellPriceHighlight",
                "sellPricePerUnitHighlight",
            ],
        ];
        for (frame, keys) in frames.iter().enumerate() {
            let at = tags
                .iter()
                .enumerate()
                .filter(|(_, t)| t.code == 1)
                .nth(frame)
                .ok_or("market frame")?
                .0;
            let mut additions = vec![];
            let mut removals = vec![];
            for (i, key) in keys.iter().enumerate() {
                let depth = (3900 + i as u16).to_le_bytes();
                let mut place = vec![0x26];
                place.extend(depth);
                place.extend(
                    if key.ends_with("Highlight") {
                        4093u16
                    } else {
                        4092
                    }
                    .to_le_bytes(),
                );
                place.push(0);
                place.extend(key.as_bytes());
                place.push(0);
                additions.push(tag(26, place));
                removals.push(tag(28, depth.to_vec()));
            }
            tags.splice(at + 1..at + 1, removals);
            tags.splice(at..at, additions);
        }
    }
    let (key, character) = match (scene, id) {
        ("friendslist", 15 | 34)
        | ("credits", 19)
        | ("delveselectorui", 15)
        | ("dropprompt", 76)
        | ("likedworlds", 13)
        | ("recipeconsumeprompt", 34)
        | ("modloader", 23 | 33 | 97) => ("highlight", 4093u16),
        ("accountlinking", 142) => ("winTitleTextField", 4092),
        ("pressstart", 0) => ("cube", 4093),
        ("trade", 114) => ("buttonLegend", 4093),
        ("crafting", 186) | ("delveselectorui" | "dropprompt", 0) => ("txtKeyboardButton", 4092),
        _ => return Ok(()),
    };
    let mut place = vec![0x26, 251, 15];
    place.extend(character.to_le_bytes());
    place.push(0);
    place.extend(key.as_bytes());
    place.push(0);
    let at = tags.iter().position(|t| t.code == 1).ok_or("init frame")?;
    tags.insert(at, tag(26, place));
    Ok(())
}

// Repair mismatches between these two pinned movies and their own timeline data.
fn fix_declarations(tags: &mut [Tag], scene: &str) -> Result<(), String> {
    use swfdec_abc::model::TraitData;
    for tag in tags
        .iter_mut()
        .filter(|t| matches!(t.code, code::DO_ABC | code::DO_ABC2))
    {
        let start = if tag.code == code::DO_ABC {
            0
        } else {
            5 + tag.body[4..]
                .iter()
                .position(|b| *b == 0)
                .ok_or("abc name")?
        };
        let mut abc = swfdec_abc::Abc::parse(&tag.body[start..]).map_err(|e| e.to_string())?;
        let name = |i| {
            abc.pool
                .multiname(i)
                .and_then(|m| abc.pool.string(m.name))
                .unwrap_or("")
        };
        if scene == "delveselectorui" {
            // Both header symbols (86,104) are DefineEditText, not MovieClip.
            let Some(class) = abc
                .instances
                .iter_mut()
                .find(|c| name(c.name) == "DelveSelector")
            else {
                continue;
            };
            let text = class
                .traits
                .iter()
                .find_map(|t| match t.data {
                    TraitData::Slot { type_index, .. } if name(type_index) == "TextField" => {
                        Some(type_index)
                    }
                    _ => None,
                })
                .ok_or("text type")?;
            let slot = class
                .traits
                .iter_mut()
                .find(|t| name(t.name) == "header")
                .ok_or("header")?;
            if let TraitData::Slot { type_index, .. } = &mut slot.data {
                *type_index = text;
            } else {
                return Err("header type".into());
            }
        } else {
            // PVPRewards reads indices 1..4 while constructing the first frame,
            // before the host can call setRewardInfo. Seed the four slots with 0.
            let Some(i) = abc
                .instances
                .iter()
                .position(|c| name(c.name) == "PVPScoreCard")
            else {
                continue;
            };
            let class = &abc.classes[i];
            let mut key = class
                .traits
                .iter()
                .find(|t| name(t.name) == "rewardQuantities")
                .ok_or("reward slot")?
                .name;
            let body = abc
                .bodies
                .iter_mut()
                .find(|b| b.method == class.cinit)
                .ok_or("score init")?;
            if body.code.pop() != Some(0x47) || !body.exceptions.is_empty() {
                return Err("unexpected score initializer".into());
            }
            body.code.push(0xd0); // getlocal0 (class)
            for _ in 0..5 {
                body.code.extend([0x24, 0]);
            }
            body.code.extend([0x56, 5, 0x61]); // newarray 5, setproperty
            while key >= 128 {
                body.code.push((key as u8) | 128);
                key >>= 7;
            }
            body.code.extend([key as u8, 0x47]);
            body.max_stack = body.max_stack.max(6);
        }
        let mut bytes = tag.body[..start].to_vec();
        bytes.extend(abc.serialize());
        tag.edited_body = Some(bytes);
        return Ok(());
    }
    Err("scene class missing".into())
}
