//! Element names and the injected enemy element knowledge (task 07): the eight Chinese element
//! characters, the English guide spellings that map to them, and the read-only query battle
//! rules use. The knowledge itself is owned by the caller (progress read from
//! `elements-ff5.json`); this module neither loads nor saves it.
//!
//! Corresponds to `src/skills/battle/rules/elements.ts` (`docs/migration-plan.md` §6 M5).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One of the eight elements, serialized as its single Chinese character matching the bridge's
/// magic names and strategy rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Element {
    #[serde(rename = "火")]
    Fire,
    #[serde(rename = "冰")]
    Ice,
    #[serde(rename = "雷")]
    Lightning,
    #[serde(rename = "水")]
    Water,
    #[serde(rename = "风")]
    Wind,
    #[serde(rename = "土")]
    Earth,
    #[serde(rename = "圣")]
    Holy,
    #[serde(rename = "毒")]
    Poison,
}

/// The eight elements, in canonical display order (`火`, `冰`, `雷`, `水`, `风`, `土`, `圣`, `毒`).
pub const ELEMENTS: [Element; 8] = [
    Element::Fire,
    Element::Ice,
    Element::Lightning,
    Element::Water,
    Element::Wind,
    Element::Earth,
    Element::Holy,
    Element::Poison,
];

/// Canonical Chinese element characters, in display order.
pub const ELEMENT_NAMES: [&str; 8] = ["火", "冰", "雷", "水", "风", "土", "圣", "毒"];

impl Element {
    /// Returns the single Chinese character representing this element.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fire => "火",
            Self::Ice => "冰",
            Self::Lightning => "雷",
            Self::Water => "水",
            Self::Wind => "风",
            Self::Earth => "土",
            Self::Holy => "圣",
            Self::Poison => "毒",
        }
    }

    /// Parses an exact Chinese element character (`"火"`, `"冰"`, ...), rejecting English spellings
    /// and surrounding whitespace (mirrors `isElement` in TypeScript).
    pub fn from_zh(value: &str) -> Option<Self> {
        match value {
            "火" => Some(Self::Fire),
            "冰" => Some(Self::Ice),
            "雷" => Some(Self::Lightning),
            "水" => Some(Self::Water),
            "风" => Some(Self::Wind),
            "土" => Some(Self::Earth),
            "圣" => Some(Self::Holy),
            "毒" => Some(Self::Poison),
            _ => None,
        }
    }
}

impl fmt::Display for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl AsRef<str> for Element {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// Normalizes an English guide spelling or Chinese element name to an [`Element`], or `None`.
///
/// Matches TypeScript `toElement`: trims whitespace, lowercases, and treats `"thunder"` as
/// lightning and `"air"` as wind.
pub fn to_element(name: &str) -> Option<Element> {
    let normalized = name.trim().to_lowercase();
    match normalized.as_str() {
        "fire" | "火" => Some(Element::Fire),
        "ice" | "冰" => Some(Element::Ice),
        "lightning" | "thunder" | "雷" => Some(Element::Lightning),
        "water" | "水" => Some(Element::Water),
        "wind" | "air" | "风" => Some(Element::Wind),
        "earth" | "土" => Some(Element::Earth),
        "holy" | "圣" => Some(Element::Holy),
        "poison" | "毒" => Some(Element::Poison),
        _ => None,
    }
}

/// Returns `true` when `value` is one of the eight exact Chinese element characters.
pub fn is_element(value: &str) -> bool {
    Element::from_zh(value).is_some()
}

/// What a battle row is known to do with an element; all three lists are Chinese elements.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnemyResistances {
    pub weak: Vec<Element>,
    pub absorb: Vec<Element>,
    pub immune: Vec<Element>,
}

/// A read-only source of enemy element knowledge consulted by battle rules.
pub trait ElementKnowledge {
    fn lookup(&self, enemy: &Value) -> Option<EnemyResistances>;
}

/// Formats `弱 冰;吸收 —` body: the known rows, or `—` when nothing is known.
pub fn describe_elements(info: &EnemyResistances) -> String {
    let weak = join_elements(&info.weak, "—");
    let absorb = join_elements(&info.absorb, "—");
    let immune = if info.immune.is_empty() {
        String::new()
    } else {
        format!(";无效 {}", join_elements(&info.immune, ""))
    };
    format!("弱 {weak};吸收 {absorb}{immune}")
}

fn join_elements(elements: &[Element], empty: &str) -> String {
    if elements.is_empty() {
        return empty.to_owned();
    }
    let mut out = String::new();
    for (index, element) in elements.iter().enumerate() {
        if index > 0 {
            out.push('、');
        }
        out.push_str(element.as_str());
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        ELEMENT_NAMES, ELEMENTS, Element, ElementKnowledge, EnemyResistances, describe_elements,
        is_element, to_element,
    };

    #[test]
    fn the_eight_elements_and_their_english_spellings_normalise() {
        let names: Vec<&str> = ELEMENTS.iter().map(|element| element.as_str()).collect();
        assert_eq!(names, vec!["火", "冰", "雷", "水", "风", "土", "圣", "毒"]);
        assert_eq!(
            ELEMENT_NAMES,
            ["火", "冰", "雷", "水", "风", "土", "圣", "毒"]
        );
        assert_eq!(to_element("fire"), Some(Element::Fire));
        assert_eq!(to_element(" Thunder "), Some(Element::Lightning));
        assert_eq!(to_element("air"), Some(Element::Wind));
        assert_eq!(to_element("holy"), Some(Element::Holy));
        assert_eq!(to_element("冰"), Some(Element::Ice));
        assert_eq!(to_element("木"), None);
        assert!(is_element("毒"));
        assert!(!is_element("lightning"));
    }

    #[test]
    fn describe_elements_shows_weaknesses_absorbs_and_immunities() {
        assert_eq!(
            describe_elements(&EnemyResistances {
                weak: vec![Element::Ice, Element::Lightning],
                absorb: vec![Element::Fire],
                immune: vec![Element::Holy],
            }),
            "弱 冰、雷;吸收 火;无效 圣"
        );
        assert_eq!(
            describe_elements(&EnemyResistances {
                weak: vec![],
                absorb: vec![],
                immune: vec![],
            }),
            "弱 —;吸收 —"
        );
    }

    #[test]
    fn element_knowledge_is_an_injected_read_only_query() {
        struct FixtureKnowledge;

        impl ElementKnowledge for FixtureKnowledge {
            fn lookup(&self, enemy: &Value) -> Option<EnemyResistances> {
                if enemy.get("book").and_then(Value::as_i64) == Some(9001) {
                    Some(EnemyResistances {
                        weak: vec![Element::Ice],
                        absorb: vec![],
                        immune: vec![],
                    })
                } else {
                    None
                }
            }
        }

        let knowledge: &dyn ElementKnowledge = &FixtureKnowledge;
        assert_eq!(
            knowledge.lookup(&json!({ "book": 9001 })),
            Some(EnemyResistances {
                weak: vec![Element::Ice],
                absorb: vec![],
                immune: vec![],
            })
        );
        assert_eq!(knowledge.lookup(&json!({ "book": 9002 })), None);
    }
}
