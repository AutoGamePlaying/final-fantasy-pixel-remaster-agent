//! Whole-title coverage aggregation for the `script-report` CLI.
//!
//! Corresponds to `src/data/script/coverage.ts`. Counts include both disk and inline sources and
//! retain concrete unknown names and per-script analysis failures.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use super::effects::{AnalysisIssue, SysCallMeaning, classify_sys_call, summarize_script};
use super::files::{ScriptFile, ScriptFileIndex, ScriptSource, locale_compare};
use super::ir::{ScriptParseError, parse_script, string_operand};
use super::mnemonics::{MNEMONIC_CATEGORIES, MnemonicCategory, classify_mnemonic};

/// Instruction and distinct-mnemonic counts for one [`MnemonicCategory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryCoverage {
    pub instructions: usize,
    pub kinds: usize,
}

/// One script whose conservative summary reported one or more analysis issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnanalyzableScript {
    pub script: String,
    pub location: String,
    pub issues: Vec<AnalysisIssue>,
}

/// Aggregated mnemonic, `SysCall`, and analyzability report across a title's scripts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptCoverage {
    pub scripts: usize,
    pub disk_scripts: usize,
    pub inline_scripts: usize,
    pub instructions: usize,
    pub mnemonic_kinds: usize,
    pub categories: IndexMap<MnemonicCategory, CategoryCoverage>,
    pub unknown_mnemonics: IndexMap<String, usize>,
    pub unknown_sys_calls: IndexMap<String, usize>,
    pub unanalyzable_scripts: Vec<UnanalyzableScript>,
}

/// Computes whole-title mnemonic and analysis coverage over `index`.
pub fn coverage_from_files(index: &ScriptFileIndex) -> Result<ScriptCoverage, ScriptParseError> {
    let mut instructions_by_category: IndexMap<MnemonicCategory, usize> = MNEMONIC_CATEGORIES
        .into_iter()
        .map(|category| (category, 0))
        .collect();
    let mut names_by_category: IndexMap<MnemonicCategory, HashSet<String>> = MNEMONIC_CATEGORIES
        .into_iter()
        .map(|category| (category, HashSet::new()))
        .collect();
    let mut mnemonic_counts: HashMap<String, usize> = HashMap::new();
    let mut unknown_mnemonics: HashMap<String, usize> = HashMap::new();
    let mut unknown_sys_calls: HashMap<String, usize> = HashMap::new();
    let mut unanalyzable_scripts: Vec<UnanalyzableScript> = Vec::new();
    let mut instructions = 0usize;

    for file in &index.files {
        let script = parse_script(&file.value, Some(&file.name))?;
        let summary = summarize_script(&script);
        if !summary.complete {
            unanalyzable_scripts.push(UnanalyzableScript {
                script: file.name.clone(),
                location: file.location.clone(),
                issues: summary.issues,
            });
        }
        for instruction in &script.instructions {
            instructions += 1;
            increment(&mut mnemonic_counts, &instruction.mnemonic);
            let category = classify_mnemonic(&instruction.mnemonic);
            *instructions_by_category.entry(category).or_insert(0) += 1;
            names_by_category
                .entry(category)
                .or_default()
                .insert(instruction.mnemonic.clone());
            if category == MnemonicCategory::Unknown {
                increment(&mut unknown_mnemonics, &instruction.mnemonic);
            }
            if instruction.mnemonic == "SysCall" {
                let name = string_operand(instruction, 0).unwrap_or("");
                if matches!(classify_sys_call(name), SysCallMeaning::Unknown { .. }) {
                    let display = if name.is_empty() {
                        "（空名字）"
                    } else {
                        name
                    };
                    increment(&mut unknown_sys_calls, display);
                }
            }
        }
    }

    let categories: IndexMap<MnemonicCategory, CategoryCoverage> = MNEMONIC_CATEGORIES
        .into_iter()
        .map(|category| {
            (
                category,
                CategoryCoverage {
                    instructions: instructions_by_category
                        .get(&category)
                        .copied()
                        .unwrap_or(0),
                    kinds: names_by_category.get(&category).map_or(0, HashSet::len),
                },
            )
        })
        .collect();

    Ok(ScriptCoverage {
        scripts: index.files.len(),
        disk_scripts: count_source(&index.files, ScriptSource::Disk),
        inline_scripts: count_source(&index.files, ScriptSource::Inline),
        instructions,
        mnemonic_kinds: mnemonic_counts.len(),
        categories,
        unknown_mnemonics: sorted_counts(unknown_mnemonics),
        unknown_sys_calls: sorted_counts(unknown_sys_calls),
        unanalyzable_scripts,
    })
}

fn increment(counts: &mut HashMap<String, usize>, name: &str) {
    *counts.entry(name.to_owned()).or_insert(0) += 1;
}

fn sorted_counts(counts: HashMap<String, usize>) -> IndexMap<String, usize> {
    let mut entries: Vec<(String, usize)> = counts.into_iter().collect();
    entries.sort_by(|(left, _), (right, _)| locale_compare(left, right));
    entries.into_iter().collect()
}

fn count_source(files: &[ScriptFile], source: ScriptSource) -> usize {
    files.iter().filter(|file| file.source == source).count()
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use crate::script::files::load_scripts;
    use crate::script::mnemonics::MnemonicCategory;
    use crate::script::test_support::fixtures_dir;
    use crate::shared::Env;

    use super::coverage_from_files;

    #[test]
    fn coverage_report_counts_categories_unknowns_and_unanalyzable_scripts() {
        let env = Env::from_pairs([(
            "FFPR_GAME_EXPORT",
            fixtures_dir().to_string_lossy().into_owned(),
        )]);
        let index = load_scripts("ff1", &env).expect("fixture scripts should load");
        let report = coverage_from_files(&index).expect("coverage report should compute");
        assert_eq!(report.scripts, 3);
        assert_eq!(report.instructions, 4);
        assert_eq!(report.mnemonic_kinds, 2);
        assert_eq!(
            report
                .categories
                .get(&MnemonicCategory::ControlFlow)
                .map(|entry| entry.instructions),
            Some(3)
        );
        assert_eq!(
            report
                .categories
                .get(&MnemonicCategory::Presentation)
                .map(|entry| entry.instructions),
            Some(1)
        );
        assert_eq!(report.unknown_mnemonics, IndexMap::<String, usize>::new());
        assert_eq!(report.unknown_sys_calls, IndexMap::<String, usize>::new());
        assert_eq!(report.unanalyzable_scripts.len(), 0);
    }
}
