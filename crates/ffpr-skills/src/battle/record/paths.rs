//! Paths for one game's battle records, element knowledge, and save-local bestiary under the
//! shared run directory. File names remain compatible with the TypeScript implementation.

use std::path::PathBuf;

use ffpr_data::shared::{Env, run_dir};

pub fn battle_log_path(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("battles-{game}.jsonl"))
}

pub fn elements_path(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("elements-{game}.json"))
}

pub fn bestiary_save_path(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("bestiary-save-{game}.json"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::shared::Env;

    use super::{battle_log_path, bestiary_save_path, elements_path};
    use crate::battle::record::tests::TempDir;

    #[test]
    fn ffpr_deps_puts_all_three_files_under_run_with_old_names()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("paths")?;
        let env = Env::from_pairs([("FFPR_DEPS", directory.path().to_string_lossy())]);
        let run = directory.path().join("run");
        assert_eq!(battle_log_path("ff5", &env), run.join("battles-ff5.jsonl"));
        assert_eq!(elements_path("ff5", &env), run.join("elements-ff5.json"));
        assert_eq!(
            bestiary_save_path("ff5", &env),
            run.join("bestiary-save-ff5.json")
        );
        assert_eq!(battle_log_path("ff6", &env), run.join("battles-ff6.jsonl"));
        Ok(())
    }

    #[test]
    fn an_explicit_environment_argument_determines_the_run_directory() {
        let first = Env::from_pairs([("FFPR_DEPS", "/tmp/ffpr-a")]);
        let second = Env::from_pairs([("FFPR_DEPS", "/tmp/ffpr-b")]);
        assert_eq!(
            elements_path("ff5", &first),
            PathBuf::from("/tmp/ffpr-a/run/elements-ff5.json")
        );
        assert_ne!(elements_path("ff5", &first), elements_path("ff5", &second));
    }
}
