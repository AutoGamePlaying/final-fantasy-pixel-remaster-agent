//! Parity dump implementation for the `data-messages` layer (`docs/rust-plan.md` §3).
//!
//! Like `src/host/cli/parity/messages.ts`: every `Data/Message/*.txt` table under the verified
//! export, parsed by [`ffpr_data::export::messages::parse_message_table`], as
//! file name -> key -> text.

use std::fs;
use std::path::Path;

use ffpr_data::export::messages::parse_message_table;
use ffpr_data::export::verify_game_export;
use ffpr_data::parity::canonical_json;
use ffpr_data::shared::Env;
use serde_json::{Map, Value};

use crate::cli::GameKey;

fn read_message_table(path: &Path) -> anyhow::Result<Value> {
    let body = fs::read_to_string(path)
        .map_err(|error| anyhow::anyhow!("读取消息表 {} 失败：{error}", path.display()))?;
    let table: Map<String, Value> = parse_message_table(&body)
        .into_iter()
        .map(|(key, text)| (key, Value::String(text)))
        .collect();
    Ok(Value::Object(table))
}

/// Reads and parses every message table of `game` and returns canonical parity JSON.
pub fn parity_dump_data_messages(game: GameKey, env: &Env) -> anyhow::Result<String> {
    let verified = verify_game_export(game.as_str(), env)?;
    let message_dir = Path::new(&verified.directory).join("Data").join("Message");
    let entries = fs::read_dir(&message_dir).map_err(|error| {
        anyhow::anyhow!(
            "读取 {} 的消息目录 {} 失败：{error}",
            game.as_str(),
            message_dir.display()
        )
    })?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| {
            anyhow::anyhow!(
                "读取 {} 的消息目录 {} 失败：{error}",
                game.as_str(),
                message_dir.display()
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".txt") {
            names.push(name);
        }
    }
    names.sort();
    let mut tables = Map::new();
    for name in names {
        let table = read_message_table(&message_dir.join(&name))?;
        tables.insert(name, table);
    }
    Ok(canonical_json(&Value::Object(tables)))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::shared::Env;
    use serde_json::Value;

    use crate::cli::GameKey;
    use crate::parity_data_messages::parity_dump_data_messages;

    #[test]
    fn dumps_parsed_messages_in_canonical_json_from_fixture_export() {
        let fixture_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("deps");
        let env = Env::from_pairs([(
            "FFPR_GAME_EXPORT",
            fixture_root.to_string_lossy().into_owned(),
        )]);

        let dump = parity_dump_data_messages(GameKey::Ff1, &env)
            .expect("fixture ff1 messages should dump");
        assert!(dump.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&dump).expect("valid JSON");
        assert_eq!(parsed["system_ja.txt"]["ITEM_TEST_SWORD"], "テスト剣");
        assert_eq!(parsed["system_en.txt"]["ITEM_TEST_SWORD"], "Test Sword");
        assert_eq!(parsed["system_zhc.txt"]["ITEM_TEST_SWORD"], "测试剑");
        assert_eq!(parsed["system_zhc.txt"]["MAP_TEST"], "测试庭院");
        assert!(parsed.get("story_mes_zhc.txt").is_none());
    }

    #[test]
    fn propagates_manifest_verification_error_when_export_is_missing() {
        let env = Env::from_pairs([("FFPR_GAME_EXPORT", "/nonexistent-ffpr-export-root-131")]);
        let err = parity_dump_data_messages(GameKey::Ff5, &env)
            .expect_err("missing directory must return an error");
        assert!(err.to_string().contains("不存在"));
        assert!(err.to_string().contains("ffpr-export build-db --keep-json"));
    }
}
