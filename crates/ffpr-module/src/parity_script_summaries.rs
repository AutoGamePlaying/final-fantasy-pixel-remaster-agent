//! Parity dump implementation for the `script-summaries` layer (`docs/rust-plan.md` §3).
//!
//! Mirrors `src/host/cli/parity/script-summaries.ts`: loads every disk and inline script of a
//! title, summarizes each into [`ffpr_data::script::ScriptSummary`], and writes canonical parity
//! JSON keyed and sorted by script name (or a single `--part <script>` summary).

use std::collections::BTreeMap;
use std::io::Write;

use anyhow::bail;
use ffpr_data::parity::{canonical_json, to_canonical_json};
use ffpr_data::script::{load_scripts, parse_script, summarize_script};
use ffpr_data::shared::Env;
use serde_json::Value;

use crate::cli::GameKey;

/// Streams the `script-summaries` parity dump (or one `--part`) as canonical JSON to `writer`.
///
/// Summarizes and formats one script at a time so large titles (e.g. FF5, ~240 MB output) stay
/// bounded in memory instead of materializing the whole JSON tree at once.
pub fn write_parity_script_summaries<W: Write>(
    game: GameKey,
    part: Option<&str>,
    env: &Env,
    writer: &mut W,
) -> anyhow::Result<()> {
    let index = load_scripts(game.as_str(), env)?;

    // Mirrors TS `entries.sort` (stable by script name) followed by `new Map(entries)`: when
    // multiple files share the exact same `file.name`, the last file in `index.files` wins.
    let mut by_name: BTreeMap<&str, usize> = BTreeMap::new();
    for (file_index, file) in index.files.iter().enumerate() {
        by_name.insert(file.name.as_str(), file_index);
    }

    if let Some(script_name) = part {
        let Some(&file_index) = by_name.get(script_name) else {
            bail!("对拍层「script-summaries」没有 part「{script_name}」");
        };
        let file = &index.files[file_index];
        let script = parse_script(&file.value, Some(&file.name))?;
        let summary = summarize_script(&script);
        let formatted = to_canonical_json(&summary)?;
        writer.write_all(formatted.as_bytes())?;
        return Ok(());
    }

    if by_name.is_empty() {
        writer.write_all(b"{}\n")?;
        return Ok(());
    }

    writer.write_all(b"{\n")?;
    for (entry_index, (&script_name, &file_index)) in by_name.iter().enumerate() {
        if entry_index > 0 {
            writer.write_all(b",\n")?;
        }
        let file = &index.files[file_index];
        let script = parse_script(&file.value, Some(&file.name))?;
        let summary = summarize_script(&script);
        let formatted = to_canonical_json(&summary)?;
        let body = formatted.strip_suffix('\n').unwrap_or(&formatted);

        let key_json = canonical_json(&Value::String(script_name.to_owned()));
        let key_token = key_json.strip_suffix('\n').unwrap_or(&key_json);
        writer.write_all(b"  ")?;
        writer.write_all(key_token.as_bytes())?;
        writer.write_all(b": ")?;
        for (line_index, line) in body.split('\n').enumerate() {
            if line_index > 0 {
                writer.write_all(b"\n  ")?;
            }
            writer.write_all(line.as_bytes())?;
        }
    }
    writer.write_all(b"\n}\n")?;
    Ok(())
}

/// Formats the `script-summaries` parity dump (or one `--part`) into a `String`.
pub fn parity_dump_script_summaries(
    game: GameKey,
    part: Option<&str>,
    env: &Env,
) -> anyhow::Result<String> {
    let mut buffer = Vec::new();
    write_parity_script_summaries(game, part, env, &mut buffer)?;
    Ok(String::from_utf8(buffer)?)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::shared::Env;
    use serde_json::Value;

    use crate::cli::GameKey;
    use crate::parity_script_summaries::parity_dump_script_summaries;

    fn fixture_env() -> Env {
        let fixture_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("script");
        Env::from_pairs([(
            "FFPR_GAME_EXPORT",
            fixture_root.to_string_lossy().into_owned(),
        )])
    }

    #[test]
    fn dumps_all_script_summaries_and_single_part_in_canonical_json() {
        let env = fixture_env();
        let full = parity_dump_script_summaries(GameKey::Ff1, None, &env)
            .expect("fixture script-summaries dump succeeds");
        assert!(full.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&full).expect("valid JSON");
        let object = parsed.as_object().expect("top level must be object");
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["sc_spec_inline", "sc_spec_shared"]);
        assert_eq!(object["sc_spec_inline"]["complete"], true);
        assert_eq!(object["sc_spec_shared"]["script"], "sc_spec_shared");

        let single = parity_dump_script_summaries(GameKey::Ff1, Some("sc_spec_inline"), &env)
            .expect("single part dump succeeds");
        let parsed_single: Value = serde_json::from_str(&single).expect("valid single part JSON");
        assert_eq!(parsed_single, object["sc_spec_inline"]);
    }

    #[test]
    fn rejects_unknown_part_with_ts_chinese_message() {
        let env = fixture_env();
        let err = parity_dump_script_summaries(GameKey::Ff1, Some("sc_missing"), &env)
            .expect_err("unknown part must fail");
        assert_eq!(
            err.to_string(),
            "对拍层「script-summaries」没有 part「sc_missing」"
        );
    }
}
