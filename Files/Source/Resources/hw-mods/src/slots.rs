//! Semantic asset slots, template-decoupled naming helpers, and timeline track aliases.
//!
//! Format 2 mods identify hero/costume portraits and future crystals by role (`face`, `party`,
//! `full`, `crystal`) rather than by the template hero's internal game file name, and name
//! custom animations after the mod hero instead of the template hero.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{ensure, Result};

/// Hero-only semantic file stem for a mod hero's auto-generated future crystal (`900000 + hero.id`).
pub const CRYSTAL_SLOT: &str = "crystal";

/// Semantic portrait slots supported inside `heroes/<id>/` and `costumes/<id>/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PortraitSlot {
    Face,
    Party,
    Full,
    FaceNonAdult,
    PartyNonAdult,
    FullNonAdult,
}

impl PortraitSlot {
    /// Recognizes a semantic portrait file stem (case-insensitive for Windows resilience).
    pub fn parse(stem: &str) -> Option<Self> {
        if stem.eq_ignore_ascii_case("face") {
            Some(Self::Face)
        } else if stem.eq_ignore_ascii_case("party") {
            Some(Self::Party)
        } else if stem.eq_ignore_ascii_case("full") {
            Some(Self::Full)
        } else if stem.eq_ignore_ascii_case("face_non_adult") {
            Some(Self::FaceNonAdult)
        } else if stem.eq_ignore_ascii_case("party_non_adult") {
            Some(Self::PartyNonAdult)
        } else if stem.eq_ignore_ascii_case("full_non_adult") {
            Some(Self::FullNonAdult)
        } else {
            None
        }
    }

    /// Canonical lowercase slot stem for error reporting and documentation.
    pub fn stem(self) -> &'static str {
        match self {
            Self::Face => "face",
            Self::Party => "party",
            Self::Full => "full",
            Self::FaceNonAdult => "face_non_adult",
            Self::PartyNonAdult => "party_non_adult",
            Self::FullNonAdult => "full_non_adult",
        }
    }

    /// Maps this semantic slot to the vanilla template Sprite name for `skin_word` (e.g. `Pantheri_N01`).
    pub fn template_name(self, skin_word: &str) -> String {
        match self {
            Self::Face => format!("UI_Icon_Hero_{skin_word}"),
            Self::Party => format!("UI_Icon_Hero_Party_{skin_word}"),
            Self::Full => format!("UI_Icon_Hero_Full_{skin_word}"),
            Self::FaceNonAdult => format!("UI_Icon_Hero_{skin_word}_NonAdult"),
            Self::PartyNonAdult => format!("UI_Icon_Hero_Party_{skin_word}_NonAdult"),
            Self::FullNonAdult => format!("UI_Icon_Hero_Full_{skin_word}_NonAdult"),
        }
    }

    /// Matches a legacy `format: 1` template-named filename in `overrides` for callers that need a hero portrait.
    pub fn matches_legacy_name(self, name: &str) -> bool {
        match self {
            Self::Face => {
                name.starts_with("UI_Icon_Hero_")
                    && !name.starts_with("UI_Icon_Hero_Full_")
                    && !name.starts_with("UI_Icon_Hero_Party_")
                    && !name.ends_with("_NonAdult")
            }
            Self::Party => name.starts_with("UI_Icon_Hero_Party_") && !name.ends_with("_NonAdult"),
            Self::Full => name.starts_with("UI_Icon_Hero_Full_") && !name.ends_with("_NonAdult"),
            Self::FaceNonAdult => {
                name.starts_with("UI_Icon_Hero_")
                    && !name.starts_with("UI_Icon_Hero_Full_")
                    && !name.starts_with("UI_Icon_Hero_Party_")
                    && name.ends_with("_NonAdult")
            }
            Self::PartyNonAdult => name.starts_with("UI_Icon_Hero_Party_") && name.ends_with("_NonAdult"),
            Self::FullNonAdult => name.starts_with("UI_Icon_Hero_Full_") && name.ends_with("_NonAdult"),
        }
    }
}

/// Replaces `old` with `new` only on ASCII alphanumeric word boundaries.
pub fn renamed(text: &str, old: &str, new: &str) -> Option<String> {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let (mut out, mut from) = (String::new(), 0);
    for (at, _) in text.match_indices(old) {
        let end = at + old.len();
        if at >= from && !is_word(text[..at].chars().next_back()) && !is_word(text[end..].chars().next()) {
            out.push_str(&text[from..at]);
            out.push_str(new);
            from = end;
        }
    }
    (from > 0).then(|| out + &text[from..])
}

/// Resolves semantic portrait slots and explicit raw template overrides into canonical template asset names.
///
/// Rejects ambiguous definitions where both a semantic slot (e.g. `face.png`) and its raw template
/// counterpart (e.g. `UI_Icon_Hero_Pantheri_N01.png`) are supplied together.
pub fn resolve_entity_pictures(
    slots: &BTreeMap<PortraitSlot, PathBuf>,
    overrides: &BTreeMap<String, PathBuf>,
    skin_word: &str,
) -> Result<BTreeMap<String, PathBuf>> {
    let mut resolved = BTreeMap::new();
    for (slot, path) in slots {
        resolved.insert(slot.template_name(skin_word), path.clone());
    }
    for (name, path) in overrides {
        ensure!(
            resolved.insert(name.clone(), path.clone()).is_none(),
            "同时提供了语义槽位图和原始模板名「{name}」，请只保留一份"
        );
    }
    Ok(resolved)
}

/// Candidate clip names inside a mod's model bundle that match a template hero's `AnimationClip`.
///
/// Prefers the mod hero's own renamed clip (e.g. `MyHero_N01_Battle_Locomotion_Idle`) and falls back
/// to the template's exact clip name (e.g. `Pantheri_N01_Battle_Locomotion_Idle`) for `format: 1`.
pub fn motion_candidates(template_clip: &str, old: &str, new: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(2);
    if let Some(own) = renamed(template_clip, old, new) {
        if own != template_clip {
            out.push(own);
        }
    }
    out.push(template_clip.to_string());
    out
}

/// Candidate game catalog `AnimationClip` names for a lobby animation name written in `mod.json`.
///
/// Allows `format: 2` mods to write `MyHero_N01_Emotion_Gesture_*` / `MyHero_Emotion_Facial_*`
/// without exposing the template hero's name, while still accepting exact vanilla clip names.
pub fn template_motion_candidates(requested: &str, old: &str, new: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(2);
    out.push(requested.to_string());
    if let Some(template) = renamed(requested, new, old) {
        if template != requested {
            out.push(template);
        }
    }
    out
}

/// Semantic aliases for template battle timeline track/object names.
///
/// Keeps `mod.json` free of template-specific names and official typos (such as `Panthery`).
pub fn timeline_aliases(raw_name: &str) -> &'static [&'static str] {
    if raw_name.starts_with("Action_Hit_Notify_") {
        &["hit"]
    } else if raw_name.starts_with("Action_ChangeCamera_") {
        &["camera"]
    } else if raw_name == "Action_ChangeMainCamera" {
        &["camera_reset"]
    } else {
        &[]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_slots_map_cleanly_to_template_names() {
        assert_eq!(PortraitSlot::parse("face"), Some(PortraitSlot::Face));
        assert_eq!(PortraitSlot::parse("PARTY"), Some(PortraitSlot::Party));
        assert_eq!(PortraitSlot::parse("full"), Some(PortraitSlot::Full));
        assert_eq!(PortraitSlot::parse("face_non_adult"), Some(PortraitSlot::FaceNonAdult));
        assert_eq!(PortraitSlot::parse("crystal"), None);

        assert_eq!(PortraitSlot::Face.template_name("Pantheri_N01"), "UI_Icon_Hero_Pantheri_N01");
        assert_eq!(PortraitSlot::Party.template_name("Pantheri_N01"), "UI_Icon_Hero_Party_Pantheri_N01");
        assert_eq!(PortraitSlot::Full.template_name("Pantheri_N01"), "UI_Icon_Hero_Full_Pantheri_N01");
        assert_eq!(PortraitSlot::FaceNonAdult.template_name("Bella_S01"), "UI_Icon_Hero_Bella_S01_NonAdult");
    }

    #[test]
    fn resolve_entity_pictures_rejects_duplicate_slot_and_raw_override() {
        let slots = BTreeMap::from([
            (PortraitSlot::Face, PathBuf::from("face.png")),
            (PortraitSlot::Full, PathBuf::from("full.png")),
        ]);
        let ok = resolve_entity_pictures(&slots, &BTreeMap::new(), "Pantheri_N01").unwrap();
        assert_eq!(ok["UI_Icon_Hero_Pantheri_N01"], PathBuf::from("face.png"));
        assert_eq!(ok["UI_Icon_Hero_Full_Pantheri_N01"], PathBuf::from("full.png"));

        let dup = BTreeMap::from([("UI_Icon_Hero_Pantheri_N01".into(), PathBuf::from("raw.png"))]);
        assert!(resolve_entity_pictures(&slots, &dup, "Pantheri_N01").is_err());
    }

    #[test]
    fn motion_and_timeline_helpers_decouple_template_names() {
        assert_eq!(
            motion_candidates("Pantheri_N01_Battle_Locomotion_Idle", "Pantheri", "MyHero"),
            vec!["MyHero_N01_Battle_Locomotion_Idle", "Pantheri_N01_Battle_Locomotion_Idle"]
        );
        assert_eq!(
            motion_candidates("Pantheri_Emotion_Facial_Smile_001", "Pantheri", "MyHero"),
            vec!["MyHero_Emotion_Facial_Smile_001", "Pantheri_Emotion_Facial_Smile_001"]
        );
        assert_eq!(
            template_motion_candidates("MyHero_N01_Emotion_Gesture_Idle", "Pantheri", "MyHero"),
            vec!["MyHero_N01_Emotion_Gesture_Idle", "Pantheri_N01_Emotion_Gesture_Idle"]
        );
        assert_eq!(timeline_aliases("Action_Hit_Notify_Panthery_N01_Swordman_ArmingSwordAttack"), &["hit"]);
        assert_eq!(timeline_aliases("Action_ChangeCamera_Panthery_N01_Swordmaster_AbsoluteSwordAttack"), &["camera"]);
        assert_eq!(timeline_aliases("Action_ChangeMainCamera"), &["camera_reset"]);
        assert!(timeline_aliases("02.OnehandSowrd").is_empty());
    }
}
