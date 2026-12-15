//! Progress inspection and per-title profile data (`src/skills/progress/`).

pub mod achievements;
pub mod bestiary;
pub mod profiles;
pub mod treasure_flags;

pub use achievements::{
    AchievementBestiaryMonster, AchievementBestiaryPlace, AchievementBestiaryView,
    AchievementProgress, AchievementTreasureView, AchievementView, AchievementViewPlace,
    AchievementViewRow, MissedTreasurePlace, MonsterGuide, TREASURE_KINDS, TreasureKinds,
    achievement_view, format_achievement_view, format_achievements, format_number,
    missed_treasure_by_area, progress_rows, read_achievements,
};
pub use bestiary::{
    BestiaryAreaCache, MonsterCache, attribute_name, element_names, format_monster_details,
    monster_status,
};

pub use profiles::{
    AchievementInfo, AreaGoal, AreaGoalKind, GameProfile, MissableRule, OneTimePlace,
    ProfileParseError, ProfileRead, empty_profile, parse_profile, read_profile,
};
pub use treasure_flags::{TreasureFlagRead, classify_treasure_flags, read_treasure_flags};
